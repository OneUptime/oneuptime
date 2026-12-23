//! Lifecycle hook sink for live `*MeasurementValue` recomputation and ClickHouse
//! `MutableMetricItem` analytics metrics (`A4-T2-04`).
//!
//! `ou-domain-incidents` intentionally has no direct dependency on `ou-telemetry` or `ou-db-ch`.
//! Instead, lifecycle hooks (`Incident`, `IncidentStateTimeline`, `Alert`, `AlertStateTimeline`,
//! `ScheduledMaintenance`, `ScheduledMaintenanceStateTimeline`) emit structured events to a
//! [`MeasurementAndAnalyticsSink`] attached on [`super::IncidentsHookDeps`]. The app layer wires
//! an implementation backed by `ou_telemetry::measurements::recompute` and
//! `ou_db_ch::mutable_metric` (`insert_mutable_metric_points`, `replace_entity_mutable_metrics`);
//! by default [`NoopMeasurementAndAnalyticsSink`] is used.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::PgService;
use std::fmt;
use uuid::Uuid;

/// Which record type a measurement recomputation or built-in analytics metric event is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MeasuredRecordKind {
    /// `Incident` / `IncidentMeasurementValue` / `oneuptime.incident.*`
    Incident,
    /// `Alert` / `AlertMeasurementValue` / `oneuptime.alert.*`
    Alert,
    /// `ScheduledMaintenance` / `ScheduledMaintenanceMeasurementValue` / `oneuptime.scheduled-maintenance.*`
    ScheduledMaintenance,
}

impl MeasuredRecordKind {
    /// Canonical PostgreSQL table / ClickHouse `primaryEntityType` name.
    pub const fn table_name(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }
}

/// One-off `Incident` milestone metric written to ClickHouse `MutableMetricItem`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IncidentAnalyticsMilestone {
    /// `Incident.rootCause` transitioned from empty to non-empty
    /// (`oneuptime.incident.time-to-root-cause-posted`).
    RootCausePosted,
    /// `Incident.postmortemPostedAt` was written with a timestamp
    /// (`oneuptime.incident.postmortem-completion-time`).
    PostmortemPosted {
        /// Timestamp recorded in `Incident.postmortemPostedAt`.
        posted_at: DateTime<Utc>,
    },
}

/// Async sink invoked by incident, alert, scheduled-maintenance, and state-timeline lifecycle
/// hooks to recompute `*MeasurementValue` rows and emit/replace/tombstone ClickHouse
/// `MutableMetricItem` analytics points (`A4-T2-04`).
///
/// Implementations must be best-effort and log rather than panic or propagate errors, because
/// lifecycle writes have already committed when these callbacks run.
#[async_trait]
pub trait MeasurementAndAnalyticsSink: Send + Sync + fmt::Debug {
    /// Recomputes project-defined `*MeasurementValue` rows + measurement ClickHouse metrics
    /// (`ou_telemetry::measurements::recompute`) AND refreshes built-in entity analytics metrics
    /// (counts, MTTA, MTTR, durations, time-in-state) for `record_ids` in `project_id`.
    async fn refresh_measurements_and_metrics(
        &self,
        service: &PgService,
        kind: MeasuredRecordKind,
        project_id: Uuid,
        record_ids: &[Uuid],
    );

    /// Emits a one-off `oneuptime.incident.severity-change` metric point when an incident's
    /// severity changes (`IncidentService.ts:7744`).
    async fn record_incident_severity_change(
        &self,
        project_id: Uuid,
        incident_id: Uuid,
        new_severity_id: Uuid,
    );

    /// Emits a one-off incident milestone metric (`oneuptime.incident.time-to-root-cause-posted`
    /// or `oneuptime.incident.postmortem-completion-time`, `IncidentService.ts:7520,9361`).
    async fn record_incident_milestone_metric(
        &self,
        project_id: Uuid,
        incident_id: Uuid,
        milestone: IncidentAnalyticsMilestone,
    );

    /// Tombstones all ClickHouse `MutableMetricItem` points (both built-in entity metrics and
    /// project-defined measurement metrics) for deleted records
    /// (`IncidentService.ts:8895`, `AlertService.ts:4514`, `ScheduledMaintenanceService.ts:1895`).
    async fn tombstone_deleted_records(
        &self,
        kind: MeasuredRecordKind,
        project_id: Uuid,
        record_ids: &[Uuid],
    );
}

/// Default no-op [`MeasurementAndAnalyticsSink`] used when the caller does not wire
/// `ou-telemetry` / ClickHouse (e.g. unit tests or deployments without ClickHouse).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopMeasurementAndAnalyticsSink;

#[async_trait]
impl MeasurementAndAnalyticsSink for NoopMeasurementAndAnalyticsSink {
    async fn refresh_measurements_and_metrics(
        &self,
        _service: &PgService,
        _kind: MeasuredRecordKind,
        _project_id: Uuid,
        _record_ids: &[Uuid],
    ) {
    }

    async fn record_incident_severity_change(
        &self,
        _project_id: Uuid,
        _incident_id: Uuid,
        _new_severity_id: Uuid,
    ) {
    }

    async fn record_incident_milestone_metric(
        &self,
        _project_id: Uuid,
        _incident_id: Uuid,
        _milestone: IncidentAnalyticsMilestone,
    ) {
    }

    async fn tombstone_deleted_records(
        &self,
        _kind: MeasuredRecordKind,
        _project_id: Uuid,
        _record_ids: &[Uuid],
    ) {
    }
}
