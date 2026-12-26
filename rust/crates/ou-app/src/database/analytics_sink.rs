//! The metrics of incidents, alerts and scheduled maintenance: the measurements a project
//! defined (`ou_telemetry::measurements::recompute`) and the built-in ones, worked out from what
//! PostgreSQL holds and written to ClickHouse's `MutableMetricItem` (`A4-T2-04`, `#16675`).
//! [`super::MetricsBehind`] calls these, behind the requests that change the records.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ou_cache::ValkeyCacheBackend;
use ou_db_ch::mutable_metric::{
    insert_mutable_metric_points, replace_entity_mutable_metrics, take_attributes_off_points,
    MutableMetricPoint,
};
use ou_db_ch::{is_permanent_clickhouse_insert_error, ClickHouseClient, ClickHouseError};
use ou_db_pg::PgService;
use ou_domain_incidents::hooks::{IncidentAnalyticsMilestone, MeasuredRecordKind};
use ou_model_hooks::state_order::{
    reached_built_in, state_list_of_table, to_state_list_row, StateListDefinition, StateListRow,
};
use ou_model_hooks::told_to_others::{is_told_in_metrics, leave_what_metrics_tell};
use ou_telemetry::measurements::{recompute, retention_days, MeasuredRecord};
use ou_telemetry::metric_catalog::{index_metric_name_service_name_map, MetricTypeEntry};
use ou_telemetry::resource_attributes::resource_attributes;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

// Exact metric names matching Node's `IncidentMetricType` & `AlertMetricType`.
pub(super) const INCIDENT_COUNT: &str = "oneuptime.incident.count";
const INCIDENT_TTA: &str = "oneuptime.incident.time-to-acknowledge";
pub(super) const INCIDENT_TTR: &str = "oneuptime.incident.time-to-resolve";
const INCIDENT_DURATION: &str = "oneuptime.incident.duration";
pub(super) const INCIDENT_TIME_IN_STATE: &str = "oneuptime.incident.time-in-state";
pub(super) const INCIDENT_SEVERITY_CHANGE: &str = "oneuptime.incident.severity-change";
const INCIDENT_POSTMORTEM_TIME: &str = "oneuptime.incident.postmortem-completion-time";
pub(super) const INCIDENT_TIME_TO_RCA: &str = "oneuptime.incident.time-to-rca";

const ALERT_COUNT: &str = "oneuptime.alert.count";
const ALERT_TTA: &str = "oneuptime.alert.time-to-acknowledge";
const ALERT_TTR: &str = "oneuptime.alert.time-to-resolve";
const ALERT_DURATION: &str = "oneuptime.alert.duration";

/// Refresh replace-list for `Incident` (deliberately excludes `time-to-rca` and `severity-change`,
/// matching Node's `IncidentService.refreshIncidentMetrics`).
const INCIDENT_REFRESH_METRIC_NAMES: [&str; 6] = [
    INCIDENT_COUNT,
    INCIDENT_TTA,
    INCIDENT_TTR,
    INCIDENT_DURATION,
    INCIDENT_TIME_IN_STATE,
    INCIDENT_POSTMORTEM_TIME,
];

/// The metrics a refresh does not work out again: each point says what was then.
const INCIDENT_ONCE_WRITTEN_METRIC_NAMES: [&str; 2] =
    [INCIDENT_SEVERITY_CHANGE, INCIDENT_TIME_TO_RCA];

/// All 8 built-in `IncidentMetricType` names tombstoned on incident delete.
const ALL_INCIDENT_METRIC_NAMES: [&str; 8] = [
    INCIDENT_TTA,
    INCIDENT_TTR,
    INCIDENT_COUNT,
    INCIDENT_DURATION,
    INCIDENT_TIME_IN_STATE,
    INCIDENT_SEVERITY_CHANGE,
    INCIDENT_POSTMORTEM_TIME,
    INCIDENT_TIME_TO_RCA,
];

/// All 4 built-in `AlertMetricType` names refreshed and tombstoned on alert lifecycle events.
const ALL_ALERT_METRIC_NAMES: [&str; 4] = [ALERT_TTA, ALERT_TTR, ALERT_COUNT, ALERT_DURATION];

/// How often a record's metrics are worked out again because the record changed meanwhile. Each
/// change asks for them itself, so a record that changes all the time is not left behind.
const MOST_ROUNDS: usize = 5;

/// A record of a project that has metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MeasuredRecordRef {
    pub(super) kind: MeasuredRecordKind,
    pub(super) project_id: Uuid,
    pub(super) id: Uuid,
}

/// Why metrics of a record were not written.
#[derive(Debug, thiserror::Error)]
pub(crate) enum MetricsError {
    /// What they are worked out from could not be read, or a value not be kept.
    #[error("PostgreSQL: {0}")]
    Postgres(#[from] sqlx::Error),
    /// ClickHouse did not take them, or not say which it has.
    #[error("{0}")]
    ClickHouse(#[from] ClickHouseError),
}

impl MetricsError {
    /// Whether ClickHouse is only away, or too busy, for now.
    pub(crate) fn is_for_now(&self) -> bool {
        matches!(self, Self::ClickHouse(error) if !is_permanent_clickhouse_insert_error(error))
    }
}

/// Works out the metrics of records from PostgreSQL and writes them to ClickHouse.
#[derive(Debug, Clone)]
pub(super) struct RecordMetrics {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    /// Where the metrics' names are claimed once for every process.
    valkey: Option<Arc<ValkeyCacheBackend>>,
}

impl RecordMetrics {
    pub(super) fn new(
        pool: PgPool,
        clickhouse: ClickHouseClient,
        valkey: Option<Arc<ValkeyCacheBackend>>,
    ) -> Self {
        Self {
            pool,
            clickhouse,
            valkey,
        }
    }

    /// Lists the metrics of the project that were written.
    async fn list_metrics(
        &self,
        service: &PgService,
        project_id: &str,
        metrics: &[MetricTypeEntry],
    ) {
        let valkey = self.valkey.as_deref();
        index_metric_name_service_name_map(&self.pool, service, valkey, project_id, metrics).await;
    }

    /// Keeps the values of the project's measurements for the records `ids`, which their pages
    /// show. That asks nothing of ClickHouse.
    pub(super) async fn keep_values(
        &self,
        service: &PgService,
        kind: MeasuredRecordKind,
        project_id: Uuid,
        ids: &[Uuid],
    ) {
        let measured = to_measured_record(kind);
        let valkey = self.valkey.as_deref();
        let kept = recompute(service, &self.pool, None, valkey, measured, project_id, ids).await;
        if let Err(error) = kept {
            tracing::warn!(
                table = kind.table_name(),
                %project_id,
                %error,
                "the measurements of records could not be worked out"
            );
        }
    }

    /// Works out the measurements and the built-in metrics of `record` from what the database
    /// holds, and writes them. Deletes those of a record that is gone.
    ///
    /// Another server may write the metrics of an older state of the record after this one. So
    /// each looks again once it has written, and starts over when the record changed: the last to
    /// write has then read the last change.
    pub(super) async fn refresh(
        &self,
        service: &PgService,
        record: MeasuredRecordRef,
    ) -> Result<(), MetricsError> {
        let mut seen = self.stands_at(record).await?;
        for _ in 0..MOST_ROUNDS {
            if seen.is_none() {
                return self.tombstone(record).await;
            }
            self.write_current(service, record).await?;
            let now = self.stands_at(record).await?;
            if now == seen {
                break;
            }
            seen = now;
        }
        Ok(())
    }

    /// What `record` is at just now, as one value that differs when it, or a row of its state
    /// timeline, changes. `None` when it is gone.
    pub(super) async fn stands_at(
        &self,
        record: MeasuredRecordRef,
    ) -> Result<Option<String>, sqlx::Error> {
        // A first page leaves the record's `updatedAt` as it is.
        let first_paged_at = match record.kind {
            MeasuredRecordKind::Incident | MeasuredRecordKind::Alert => r#"r."firstPagedAt""#,
            MeasuredRecordKind::ScheduledMaintenance => "NULL",
        };
        let table = record.kind.table_name();
        let to_record = format!("{}{}Id", table[..1].to_ascii_lowercase(), &table[1..]);
        let sql = format!(
            r#"SELECT concat_ws('|', r."updatedAt", {first_paged_at}, (
                   SELECT md5(string_agg(
                       concat_ws(',', t."_id", t."{to_record_state}", t."startsAt", t."endsAt"),
                       ';' ORDER BY t."_id"))
                   FROM "{table}StateTimeline" t
                   WHERE t."{to_record}" = r."_id" AND t."deletedAt" IS NULL))
               FROM "{table}" r
               WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
            to_record_state = format_args!("{}StateId", &to_record[..to_record.len() - 2]),
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(record.id)
            .bind(record.project_id)
            .fetch_optional(&self.pool)
            .await
    }

    async fn write_current(
        &self,
        service: &PgService,
        record: MeasuredRecordRef,
    ) -> Result<(), MetricsError> {
        let MeasuredRecordRef {
            kind,
            project_id,
            id,
        } = record;
        let measured = recompute(
            service,
            &self.pool,
            Some(&self.clickhouse),
            self.valkey.as_deref(),
            to_measured_record(kind),
            project_id,
            &[id],
        )
        .await?;
        if let Some(error) = measured.unwritten {
            return Err(error.into());
        }
        match kind {
            MeasuredRecordKind::Incident => {
                self.refresh_incident_builtin_metrics(service, project_id, id)
                    .await
            }
            MeasuredRecordKind::Alert => {
                self.refresh_alert_builtin_metrics(service, project_id, id)
                    .await
            }
            MeasuredRecordKind::ScheduledMaintenance => Ok(()),
        }
    }

    async fn load_state_rows(
        &self,
        table: &str,
        project_id: Uuid,
    ) -> Result<(&'static StateListDefinition, Vec<StateListRow>), sqlx::Error> {
        let def = state_list_of_table(table).ok_or_else(|| {
            sqlx::Error::Configuration(format!("Unknown state table {table}").into())
        })?;
        let sql = format!(
            r#"SELECT to_jsonb(s) FROM "{table}" s WHERE s."projectId" = $1 AND s."deletedAt" IS NULL"#
        );
        let rows: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .fetch_all(&self.pool)
            .await?;
        let parsed = rows
            .iter()
            .filter_map(Value::as_object)
            .map(|obj| to_state_list_row(def, obj))
            .collect();
        Ok((def, parsed))
    }

    async fn load_incident_base_context(
        &self,
        project_id: Uuid,
        incident_id: Uuid,
    ) -> Result<Option<IncidentMetricContext>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT i."createdAt", i."declaredAt", i."postmortemPostedAt",
                      COALESCE(i."isPrivate", FALSE) AS is_private,
                      i."incidentSeverityId", sev."name" AS severity_name, i."customFields",
                      ARRAY(SELECT l."name" FROM "IncidentLabel" j
                            JOIN "Label" l ON l."_id" = j."labelId" AND l."deletedAt" IS NULL
                            WHERE j."incidentId" = i."_id" ORDER BY l."name", l."_id") AS labels,
                      ARRAY(SELECT m."_id"::text FROM "IncidentMonitor" j
                            JOIN "Monitor" m ON m."_id" = j."monitorId" AND m."deletedAt" IS NULL
                            WHERE j."incidentId" = i."_id" ORDER BY m."_id") AS monitor_ids,
                      ARRAY(SELECT m."name" FROM "IncidentMonitor" j
                            JOIN "Monitor" m ON m."_id" = j."monitorId" AND m."deletedAt" IS NULL
                            WHERE j."incidentId" = i."_id" ORDER BY m."_id") AS monitor_names,
                      ARRAY(SELECT o."_id"::text FROM "IncidentServiceLevelObjective" j
                            JOIN "ServiceLevelObjective" o
                              ON o."_id" = j."serviceLevelObjectiveId" AND o."deletedAt" IS NULL
                            WHERE j."incidentId" = i."_id" ORDER BY o."_id") AS slo_ids,
                      ARRAY(SELECT o."name" FROM "IncidentServiceLevelObjective" j
                            JOIN "ServiceLevelObjective" o
                              ON o."_id" = j."serviceLevelObjectiveId" AND o."deletedAt" IS NULL
                            WHERE j."incidentId" = i."_id" ORDER BY o."_id") AS slo_names,
                      ARRAY(SELECT u."_id"::text FROM "IncidentOwnerUser" j
                            JOIN "User" u ON u."_id" = j."userId" AND u."deletedAt" IS NULL
                            WHERE j."incidentId" = i."_id" AND j."deletedAt" IS NULL
                            ORDER BY u."_id") AS owner_user_ids,
                      ARRAY(SELECT COALESCE(u."name", '') FROM "IncidentOwnerUser" j
                            JOIN "User" u ON u."_id" = j."userId" AND u."deletedAt" IS NULL
                            WHERE j."incidentId" = i."_id" AND j."deletedAt" IS NULL
                            ORDER BY u."_id") AS owner_user_names,
                      ARRAY(SELECT t."_id"::text FROM "IncidentOwnerTeam" j
                            JOIN "Team" t ON t."_id" = j."teamId" AND t."deletedAt" IS NULL
                            WHERE j."incidentId" = i."_id" AND j."deletedAt" IS NULL
                            ORDER BY t."_id") AS owner_team_ids,
                      ARRAY(SELECT t."name" FROM "IncidentOwnerTeam" j
                            JOIN "Team" t ON t."_id" = j."teamId" AND t."deletedAt" IS NULL
                            WHERE j."incidentId" = i."_id" AND j."deletedAt" IS NULL
                            ORDER BY t."_id") AS owner_team_names
               FROM "Incident" i
               LEFT JOIN "IncidentSeverity" sev
                 ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
               WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let labels: Vec<String> = row.try_get("labels")?;
        let custom_fields: Option<Value> = row.try_get("customFields")?;
        let mut attrs = resource_attributes(&labels, custom_fields.as_ref());
        attrs.insert("incidentId".into(), incident_id.to_string());
        attrs.insert("projectId".into(), project_id.to_string());
        insert_joined(
            &mut attrs,
            "monitorIds",
            row.try_get::<Vec<String>, _>("monitor_ids")?,
        );
        insert_joined(
            &mut attrs,
            "monitorNames",
            row.try_get::<Vec<String>, _>("monitor_names")?,
        );
        insert_joined(
            &mut attrs,
            "serviceLevelObjectiveIds",
            row.try_get::<Vec<String>, _>("slo_ids")?,
        );
        insert_joined(
            &mut attrs,
            "serviceLevelObjectiveNames",
            row.try_get::<Vec<String>, _>("slo_names")?,
        );
        if let Some(sev_id) = row.try_get::<Option<Uuid>, _>("incidentSeverityId")? {
            attrs.insert("incidentSeverityId".into(), sev_id.to_string());
        }
        if let Some(sev_name) = row.try_get::<Option<String>, _>("severity_name")? {
            attrs.insert("incidentSeverityName".into(), sev_name);
        }
        insert_joined(
            &mut attrs,
            "ownerUserIds",
            row.try_get::<Vec<String>, _>("owner_user_ids")?,
        );
        insert_joined(
            &mut attrs,
            "ownerUserNames",
            row.try_get::<Vec<String>, _>("owner_user_names")?,
        );
        insert_joined(
            &mut attrs,
            "ownerTeamIds",
            row.try_get::<Vec<String>, _>("owner_team_ids")?,
        );
        insert_joined(
            &mut attrs,
            "ownerTeamNames",
            row.try_get::<Vec<String>, _>("owner_team_names")?,
        );
        // Whoever may read the project's metrics reads them, also who may not read the incident.
        let is_private: bool = row.try_get("is_private")?;
        if is_private {
            leave_what_metrics_tell(&mut attrs);
        }
        Ok(Some(IncidentMetricContext {
            created_at: row.try_get("createdAt")?,
            declared_at: row.try_get("declaredAt")?,
            postmortem_posted_at: row.try_get("postmortemPostedAt")?,
            is_private,
            base_attributes: attrs,
        }))
    }

    async fn refresh_incident_builtin_metrics(
        &self,
        service: &PgService,
        project_id: Uuid,
        incident_id: Uuid,
    ) -> Result<(), MetricsError> {
        let Some(ctx) = self
            .load_incident_base_context(project_id, incident_id)
            .await?
        else {
            return Ok(());
        };
        let ai_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "AIRun"
               WHERE "runType" = 'Investigation'
                 AND "status" = 'Completed'
                 AND "triggeredByIncidentId" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(0);
        let ai_investigated = (ai_count > 0).to_string();

        type IncidentTimelineRow = (
            Uuid,
            Uuid,
            Option<String>,
            Option<bool>,
            Option<DateTime<Utc>>,
            Option<DateTime<Utc>>,
        );
        let timelines: Vec<IncidentTimelineRow> = sqlx::query_as(
            r#"SELECT tl."_id", tl."incidentStateId", st."name", st."isCreatedState",
                      tl."startsAt", tl."endsAt"
               FROM "IncidentStateTimeline" tl
               LEFT JOIN "IncidentState" st
                 ON st."_id" = tl."incidentStateId" AND st."deletedAt" IS NULL
               WHERE tl."incidentId" = $1 AND tl."deletedAt" IS NULL
               ORDER BY tl."startsAt" ASC NULLS LAST, tl."_id" ASC"#,
        )
        .bind(incident_id)
        .fetch_all(&self.pool)
        .await?;

        let (state_def, state_rows) = self.load_state_rows("IncidentState", project_id).await?;
        let now = Utc::now();
        let starts_at = timelines
            .first()
            .and_then(|t| t.4)
            .or(ctx.declared_at)
            .or(ctx.created_at)
            .unwrap_or(now);

        let mut points: Vec<MutableMetricPoint> = Vec::new();
        let mut catalog: Vec<MetricTypeEntry> = Vec::new();

        points.push(point(
            INCIDENT_COUNT,
            INCIDENT_COUNT,
            starts_at,
            1.0,
            ctx.base_attributes.clone(),
        ));
        catalog.push(catalog_entry(
            INCIDENT_COUNT,
            "Number of incidents created",
            "",
        ));

        let ack_row = timelines.iter().find(|t| {
            matches!(
                state_reached(state_def, &state_rows, &t.1.to_string()),
                Some("isAcknowledgedState" | "isResolvedState")
            )
        });
        if let Some(ack) = ack_row {
            let ack_at = ack.4.unwrap_or(now);
            let mut attrs = ctx.base_attributes.clone();
            attrs.insert("aiInvestigated".into(), ai_investigated.clone());
            points.push(point(
                INCIDENT_TTA,
                INCIDENT_TTA,
                ack.4.or(ctx.declared_at).or(ctx.created_at).unwrap_or(now),
                diff_seconds(ack_at, starts_at),
                attrs,
            ));
            catalog.push(catalog_entry(
                INCIDENT_TTA,
                "Time taken to acknowledge the incident",
                "seconds",
            ));
        }

        let res_row = timelines.iter().find(|t| {
            state_reached(state_def, &state_rows, &t.1.to_string()) == Some("isResolvedState")
        });
        if let Some(res) = res_row {
            let res_at = res.4.unwrap_or(now);
            let mut ttr_attrs = ctx.base_attributes.clone();
            ttr_attrs.insert("aiInvestigated".into(), ai_investigated);
            points.push(point(
                INCIDENT_TTR,
                INCIDENT_TTR,
                res.4.or(ctx.declared_at).or(ctx.created_at).unwrap_or(now),
                diff_seconds(res_at, starts_at),
                ttr_attrs,
            ));
            catalog.push(catalog_entry(
                INCIDENT_TTR,
                "Time taken to resolve the incident",
                "seconds",
            ));

            points.push(point(
                INCIDENT_DURATION,
                INCIDENT_DURATION,
                res_at,
                diff_seconds(res_at, starts_at),
                ctx.base_attributes.clone(),
            ));
            catalog.push(catalog_entry(
                INCIDENT_DURATION,
                "Duration of the incident",
                "seconds",
            ));

            if let Some(posted_at) = ctx.postmortem_posted_at {
                points.push(point(
                    INCIDENT_POSTMORTEM_TIME,
                    INCIDENT_POSTMORTEM_TIME,
                    posted_at,
                    diff_seconds(posted_at, res_at),
                    ctx.base_attributes.clone(),
                ));
                catalog.push(catalog_entry(
                    INCIDENT_POSTMORTEM_TIME,
                    "Time from incident resolution to postmortem publication",
                    "seconds",
                ));
            }
        }

        let mut has_time_in_state = false;
        for tl in &timelines {
            let (Some(tl_start), Some(tl_end)) = (tl.4, tl.5) else {
                continue;
            };
            has_time_in_state = true;
            let state_id_str = tl.1.to_string();
            let reached = state_reached(state_def, &state_rows, &state_id_str);
            let is_resolved = reached == Some("isResolvedState");
            let is_acked = reached == Some("isAcknowledgedState");
            let mut attrs = ctx.base_attributes.clone();
            attrs.insert(
                "incidentStateName".into(),
                tl.2.clone().unwrap_or_else(|| "Unknown".into()),
            );
            attrs.insert("incidentStateId".into(), state_id_str);
            attrs.insert("isCreatedState".into(), tl.3.unwrap_or(false).to_string());
            attrs.insert("isAcknowledgedState".into(), is_acked.to_string());
            attrs.insert("isResolvedState".into(), is_resolved.to_string());
            points.push(point(
                INCIDENT_TIME_IN_STATE,
                &format!("time-in-state:{}", tl.0),
                tl_start,
                diff_seconds(tl_end, tl_start),
                attrs,
            ));
        }
        if has_time_in_state {
            catalog.push(catalog_entry(
                INCIDENT_TIME_IN_STATE,
                "Time spent in each incident state (e.g. Created, Investigating, Acknowledged)",
                "seconds",
            ));
        }

        let retention = i64::from(retention_days(&self.pool).await);
        let managed: Vec<String> = INCIDENT_REFRESH_METRIC_NAMES
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let pid = project_id.to_string();
        replace_entity_mutable_metrics(
            &self.clickhouse,
            &pid,
            "Incident",
            &incident_id.to_string(),
            &managed,
            &points,
            retention,
        )
        .await?;
        // One made private had points before that say its fields.
        if ctx.is_private {
            take_attributes_off_points(
                &self.clickhouse,
                &pid,
                "Incident",
                &incident_id.to_string(),
                &INCIDENT_ONCE_WRITTEN_METRIC_NAMES.map(str::to_string),
                is_told_in_metrics,
                retention,
            )
            .await?;
        }
        self.list_metrics(service, &pid, &catalog).await;
        Ok(())
    }

    async fn refresh_alert_builtin_metrics(
        &self,
        service: &PgService,
        project_id: Uuid,
        alert_id: Uuid,
    ) -> Result<(), MetricsError> {
        let row = sqlx::query(
            r#"SELECT a."createdAt", a."monitorId", m."name" AS monitor_name,
                      COALESCE(a."isPrivate", FALSE) AS is_private,
                      a."alertSeverityId", sev."name" AS severity_name, a."customFields",
                      ARRAY(SELECT l."name" FROM "AlertLabel" j
                            JOIN "Label" l ON l."_id" = j."labelId" AND l."deletedAt" IS NULL
                            WHERE j."alertId" = a."_id" ORDER BY l."name", l."_id") AS labels,
                      ARRAY(SELECT o."_id"::text FROM "AlertServiceLevelObjective" j
                            JOIN "ServiceLevelObjective" o
                              ON o."_id" = j."serviceLevelObjectiveId" AND o."deletedAt" IS NULL
                            WHERE j."alertId" = a."_id" ORDER BY o."_id") AS slo_ids,
                      ARRAY(SELECT o."name" FROM "AlertServiceLevelObjective" j
                            JOIN "ServiceLevelObjective" o
                              ON o."_id" = j."serviceLevelObjectiveId" AND o."deletedAt" IS NULL
                            WHERE j."alertId" = a."_id" ORDER BY o."_id") AS slo_names
               FROM "Alert" a
               LEFT JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
               LEFT JOIN "AlertSeverity" sev
                 ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
               WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(());
        };
        let labels: Vec<String> = row.try_get("labels")?;
        let custom_fields: Option<Value> = row.try_get("customFields")?;
        let created_at: Option<DateTime<Utc>> = row.try_get("createdAt")?;
        let mut base = resource_attributes(&labels, custom_fields.as_ref());
        base.insert("alertId".into(), alert_id.to_string());
        base.insert("projectId".into(), project_id.to_string());
        if let Some(mid) = row.try_get::<Option<Uuid>, _>("monitorId")? {
            base.insert("monitorId".into(), mid.to_string());
        }
        if let Some(mname) = row.try_get::<Option<String>, _>("monitor_name")? {
            base.insert("monitorName".into(), mname);
        }
        insert_joined(
            &mut base,
            "serviceLevelObjectiveIds",
            row.try_get::<Vec<String>, _>("slo_ids")?,
        );
        insert_joined(
            &mut base,
            "serviceLevelObjectiveNames",
            row.try_get::<Vec<String>, _>("slo_names")?,
        );
        if let Some(sid) = row.try_get::<Option<Uuid>, _>("alertSeverityId")? {
            base.insert("alertSeverityId".into(), sid.to_string());
        }
        if let Some(sname) = row.try_get::<Option<String>, _>("severity_name")? {
            base.insert("alertSeverityName".into(), sname);
        }
        if row.try_get("is_private")? {
            leave_what_metrics_tell(&mut base);
        }

        let timelines: Vec<(Uuid, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "alertStateId", "startsAt" FROM "AlertStateTimeline"
               WHERE "alertId" = $1 AND "deletedAt" IS NULL
               ORDER BY "startsAt" ASC NULLS LAST, "_id" ASC"#,
        )
        .bind(alert_id)
        .fetch_all(&self.pool)
        .await?;
        let (state_def, state_rows) = self.load_state_rows("AlertState", project_id).await?;
        let now = Utc::now();
        let starts_at = timelines
            .first()
            .and_then(|t| t.1)
            .or(created_at)
            .unwrap_or(now);

        let mut points = vec![point(
            ALERT_COUNT,
            ALERT_COUNT,
            starts_at,
            1.0,
            base.clone(),
        )];
        let mut catalog = vec![catalog_entry(ALERT_COUNT, "Number of alerts created", "")];

        if let Some(ack) = timelines.iter().find(|t| {
            matches!(
                state_reached(state_def, &state_rows, &t.0.to_string()),
                Some("isAcknowledgedState" | "isResolvedState")
            )
        }) {
            let ack_at = ack.1.unwrap_or(now);
            points.push(point(
                ALERT_TTA,
                ALERT_TTA,
                ack.1.or(created_at).unwrap_or(now),
                diff_seconds(ack_at, starts_at),
                base.clone(),
            ));
            catalog.push(catalog_entry(
                ALERT_TTA,
                "Time taken to acknowledge the alert",
                "seconds",
            ));
        }
        if let Some(res) = timelines.iter().find(|t| {
            state_reached(state_def, &state_rows, &t.0.to_string()) == Some("isResolvedState")
        }) {
            let res_at = res.1.unwrap_or(now);
            points.push(point(
                ALERT_TTR,
                ALERT_TTR,
                res.1.or(created_at).unwrap_or(now),
                diff_seconds(res_at, starts_at),
                base.clone(),
            ));
            catalog.push(catalog_entry(
                ALERT_TTR,
                "Time taken to resolve the alert",
                "seconds",
            ));
            points.push(point(
                ALERT_DURATION,
                ALERT_DURATION,
                res_at,
                diff_seconds(res_at, starts_at),
                base,
            ));
            catalog.push(catalog_entry(
                ALERT_DURATION,
                "Duration of the alert",
                "seconds",
            ));
        }

        let retention = i64::from(retention_days(&self.pool).await);
        let managed: Vec<String> = ALL_ALERT_METRIC_NAMES
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let pid = project_id.to_string();
        replace_entity_mutable_metrics(
            &self.clickhouse,
            &pid,
            "Alert",
            &alert_id.to_string(),
            &managed,
            &points,
            retention,
        )
        .await?;
        self.list_metrics(service, &pid, &catalog).await;
        Ok(())
    }
}

struct IncidentMetricContext {
    created_at: Option<DateTime<Utc>>,
    declared_at: Option<DateTime<Utc>>,
    postmortem_posted_at: Option<DateTime<Utc>>,
    is_private: bool,
    base_attributes: BTreeMap<String, String>,
}

fn to_measured_record(kind: MeasuredRecordKind) -> MeasuredRecord {
    match kind {
        MeasuredRecordKind::Incident => MeasuredRecord::Incident,
        MeasuredRecordKind::Alert => MeasuredRecord::Alert,
        MeasuredRecordKind::ScheduledMaintenance => MeasuredRecord::ScheduledMaintenance,
    }
}

fn state_reached(
    def: &StateListDefinition,
    rows: &[StateListRow],
    state_id: &str,
) -> Option<&'static str> {
    let row = rows.iter().find(|r| r.id == state_id)?;
    reached_built_in(def, rows, row)
}

fn insert_joined(attrs: &mut BTreeMap<String, String>, key: &str, values: Vec<String>) {
    let joined = values
        .into_iter()
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    attrs.insert(key.to_string(), joined);
}

fn diff_seconds(end: DateTime<Utc>, start: DateTime<Utc>) -> f64 {
    end.signed_duration_since(start).num_seconds() as f64
}

fn point(
    name: &str,
    metric_point_id: &str,
    time: DateTime<Utc>,
    value: f64,
    attributes: BTreeMap<String, String>,
) -> MutableMetricPoint {
    MutableMetricPoint {
        name: name.to_string(),
        metric_point_id: metric_point_id.to_string(),
        metric_point_type: "Sum".to_string(),
        time,
        value,
        attributes,
    }
}

fn catalog_entry(name: &str, description: &str, unit: &str) -> MetricTypeEntry {
    MetricTypeEntry {
        name: name.to_string(),
        description: Some(description.to_string()),
        unit: Some(unit.to_string()),
        is_monotonic: None,
        aggregation_temporality: None,
        service_ids: Vec::new(),
    }
}

impl RecordMetrics {
    /// Writes one point, `point_id`, for a severity an incident was given at `at`
    /// (`oneuptime.incident.severity-change`), and lists the metric through `service`.
    pub(super) async fn severity_change(
        &self,
        service: Option<&PgService>,
        incident: MeasuredRecordRef,
        new_severity_id: Uuid,
        at: DateTime<Utc>,
        point_id: Uuid,
    ) -> Result<(), MetricsError> {
        let context = self.load_incident_base_context(incident.project_id, incident.id);
        let Some(context) = context.await? else {
            return Ok(());
        };
        let severity_name: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "name" FROM "IncidentSeverity"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(new_severity_id)
        .fetch_optional(&self.pool)
        .await?;
        let mut attrs = context.base_attributes;
        attrs.insert("newIncidentSeverityId".into(), new_severity_id.to_string());
        attrs.insert(
            "newIncidentSeverityName".into(),
            severity_name.flatten().unwrap_or_default(),
        );
        let point = point(
            INCIDENT_SEVERITY_CHANGE,
            &format!("severity-change:{point_id}"),
            at,
            1.0,
            attrs,
        );
        self.write_point(incident, point).await?;
        let listed = catalog_entry(
            INCIDENT_SEVERITY_CHANGE,
            "Count of incident severity changes",
            "",
        );
        self.list_metric(service, incident, listed).await;
        Ok(())
    }

    /// Writes how long `incident` had waited when OneUptime AI posted its first analysis of it,
    /// at `at` (`recordTimeToRootCausePostedMetric`), and lists the metric through `service`.
    pub(super) async fn first_analysis(
        &self,
        service: Option<&PgService>,
        incident: MeasuredRecordRef,
        at: DateTime<Utc>,
    ) -> Result<(), MetricsError> {
        let context = self.load_incident_base_context(incident.project_id, incident.id);
        let Some(context) = context.await? else {
            return Ok(());
        };
        let start = context.created_at.or(context.declared_at).unwrap_or(at);
        let mut attrs = context.base_attributes;
        // Every point is of an analysis of OneUptime AI.
        attrs.insert("aiInvestigated".into(), "true".into());
        let point = point(
            INCIDENT_TIME_TO_RCA,
            INCIDENT_TIME_TO_RCA,
            at,
            diff_seconds(at, start),
            attrs,
        );
        self.write_point(incident, point).await?;
        let listed = catalog_entry(
            INCIDENT_TIME_TO_RCA,
            "Time from incident creation to the AI investigation's posted root-cause analysis",
            "seconds",
        );
        self.list_metric(service, incident, listed).await;
        Ok(())
    }

    /// Lists `metric`, a point of which was written for `incident`. Without a service, which goes
    /// before the server does, the next point lists it.
    async fn list_metric(
        &self,
        service: Option<&PgService>,
        incident: MeasuredRecordRef,
        metric: MetricTypeEntry,
    ) {
        if let Some(service) = service {
            let project_id = incident.project_id.to_string();
            self.list_metrics(service, &project_id, &[metric]).await;
        }
    }

    /// Writes one point for a milestone `incident` reached.
    pub(super) async fn milestone(
        &self,
        incident: MeasuredRecordRef,
        milestone: IncidentAnalyticsMilestone,
    ) -> Result<(), MetricsError> {
        let context = self.load_incident_base_context(incident.project_id, incident.id);
        let Some(context) = context.await? else {
            return Ok(());
        };
        let IncidentAnalyticsMilestone::PostmortemPosted { posted_at } = milestone;
        let Some(resolved_at) = self.resolved_at(incident).await? else {
            return Ok(());
        };
        let point = point(
            INCIDENT_POSTMORTEM_TIME,
            INCIDENT_POSTMORTEM_TIME,
            posted_at,
            diff_seconds(posted_at, resolved_at),
            context.base_attributes,
        );
        self.write_point(incident, point).await
    }

    /// When `incident` first came to its resolved state.
    async fn resolved_at(
        &self,
        incident: MeasuredRecordRef,
    ) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
        let (state_def, state_rows) = self
            .load_state_rows("IncidentState", incident.project_id)
            .await?;
        let timelines: Vec<(Uuid, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "incidentStateId", "startsAt" FROM "IncidentStateTimeline"
               WHERE "incidentId" = $1 AND "deletedAt" IS NULL
               ORDER BY "startsAt" ASC NULLS LAST, "_id" ASC"#,
        )
        .bind(incident.id)
        .fetch_all(&self.pool)
        .await?;
        let resolved = timelines.into_iter().find(|(state, _)| {
            state_reached(state_def, &state_rows, &state.to_string()) == Some("isResolvedState")
        });
        Ok(resolved.and_then(|(_, starts_at)| starts_at))
    }

    async fn write_point(
        &self,
        incident: MeasuredRecordRef,
        point: MutableMetricPoint,
    ) -> Result<(), MetricsError> {
        insert_mutable_metric_points(
            &self.clickhouse,
            &incident.project_id.to_string(),
            incident.kind.table_name(),
            &incident.id.to_string(),
            &[point],
            i64::from(retention_days(&self.pool).await),
        )
        .await?;
        Ok(())
    }

    /// Deletes the metrics of a record that is gone: the built-in ones, and those of its
    /// project's measurements (`IncidentService.ts:8895`, `AlertService.ts:4514`,
    /// `ScheduledMaintenanceService.ts:1895`).
    pub(super) async fn tombstone(&self, record: MeasuredRecordRef) -> Result<(), MetricsError> {
        let table = record.kind.table_name();
        let measurement_sql = format!(
            r#"SELECT "metricName" FROM "{table}Measurement"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "metricName" <> ''"#
        );
        let mut names: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(measurement_sql))
            .bind(record.project_id)
            .fetch_all(&self.pool)
            .await?;
        let built_in: &[&str] = match record.kind {
            MeasuredRecordKind::Incident => &ALL_INCIDENT_METRIC_NAMES,
            MeasuredRecordKind::Alert => &ALL_ALERT_METRIC_NAMES,
            MeasuredRecordKind::ScheduledMaintenance => &[],
        };
        names.extend(built_in.iter().map(|name| (*name).to_string()));
        if names.is_empty() {
            return Ok(());
        }
        replace_entity_mutable_metrics(
            &self.clickhouse,
            &record.project_id.to_string(),
            table,
            &record.id.to_string(),
            &names,
            &[],
            i64::from(retention_days(&self.pool).await),
        )
        .await?;
        Ok(())
    }
}
