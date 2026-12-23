//! Live [`MeasurementAndAnalyticsSink`] wiring `ou_telemetry::measurements::recompute` and
//! ClickHouse `MutableMetricItem` built-in Incident & Alert analytics metrics into PostgreSQL
//! lifecycle hooks (`A4-T2-04`, `#16675`).

use std::collections::BTreeMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_ch::mutable_metric::{
    insert_mutable_metric_points, replace_entity_mutable_metrics, MutableMetricPoint,
};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::PgService;
use ou_domain_incidents::hooks::{
    IncidentAnalyticsMilestone, MeasuredRecordKind, MeasurementAndAnalyticsSink,
};
use ou_model_hooks::state_order::{
    reached_built_in, state_list_of_table, to_state_list_row, StateListDefinition, StateListRow,
};
use ou_telemetry::measurements::{recompute, resource_attributes, retention_days, MeasuredRecord};
use ou_telemetry::metric_catalog::{index_metric_name_service_name_map, MetricTypeEntry};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

// Exact metric names matching Node's `IncidentMetricType` & `AlertMetricType`.
const INCIDENT_COUNT: &str = "oneuptime.incident.count";
const INCIDENT_TTA: &str = "oneuptime.incident.time-to-acknowledge";
const INCIDENT_TTR: &str = "oneuptime.incident.time-to-resolve";
const INCIDENT_DURATION: &str = "oneuptime.incident.duration";
const INCIDENT_TIME_IN_STATE: &str = "oneuptime.incident.time-in-state";
const INCIDENT_SEVERITY_CHANGE: &str = "oneuptime.incident.severity-change";
const INCIDENT_POSTMORTEM_TIME: &str = "oneuptime.incident.postmortem-completion-time";
const INCIDENT_TIME_TO_RCA: &str = "oneuptime.incident.time-to-rca";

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

/// Live [`MeasurementAndAnalyticsSink`] backed by PostgreSQL (`ou_telemetry::measurements`) and
/// ClickHouse (`ou_db_ch::mutable_metric`).
#[derive(Debug, Clone)]
pub struct LiveMeasurementAndAnalyticsSink {
    pool: PgPool,
    clickhouse: Option<ClickHouseClient>,
}

impl LiveMeasurementAndAnalyticsSink {
    /// Creates a new sink targeting `pool` and optional `clickhouse`.
    pub fn new(pool: PgPool, clickhouse: Option<ClickHouseClient>) -> Self {
        Self { pool, clickhouse }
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
                      ARRAY(SELECT COALESCE(NULLIF(u."name", ''), u."email", '') FROM "IncidentOwnerUser" j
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
        Ok(Some(IncidentMetricContext {
            created_at: row.try_get("createdAt")?,
            declared_at: row.try_get("declaredAt")?,
            postmortem_posted_at: row.try_get("postmortemPostedAt")?,
            base_attributes: attrs,
        }))
    }

    async fn refresh_incident_builtin_metrics(
        &self,
        service: &PgService,
        ch: &ClickHouseClient,
        project_id: Uuid,
        incident_id: Uuid,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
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
            ch,
            &pid,
            "Incident",
            &incident_id.to_string(),
            &managed,
            &points,
            retention,
        )
        .await?;
        index_metric_name_service_name_map(&self.pool, service, None, &pid, &catalog).await;
        Ok(())
    }

    async fn refresh_alert_builtin_metrics(
        &self,
        service: &PgService,
        ch: &ClickHouseClient,
        project_id: Uuid,
        alert_id: Uuid,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let row = sqlx::query(
            r#"SELECT a."createdAt", a."monitorId", m."name" AS monitor_name,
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
            ch,
            &pid,
            "Alert",
            &alert_id.to_string(),
            &managed,
            &points,
            retention,
        )
        .await?;
        index_metric_name_service_name_map(&self.pool, service, None, &pid, &catalog).await;
        Ok(())
    }
}

struct IncidentMetricContext {
    created_at: Option<DateTime<Utc>>,
    declared_at: Option<DateTime<Utc>>,
    postmortem_posted_at: Option<DateTime<Utc>>,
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

#[async_trait]
impl MeasurementAndAnalyticsSink for LiveMeasurementAndAnalyticsSink {
    async fn refresh_measurements_and_metrics(
        &self,
        service: &PgService,
        kind: MeasuredRecordKind,
        project_id: Uuid,
        record_ids: &[Uuid],
    ) {
        if record_ids.is_empty() {
            return;
        }
        if let Err(err) = recompute(
            service,
            &self.pool,
            self.clickhouse.as_ref(),
            to_measured_record(kind),
            project_id,
            record_ids,
        )
        .await
        {
            tracing::error!(
                table = kind.table_name(),
                project_id = %project_id,
                error = %err,
                "Failed to recompute measurement values"
            );
        }
        let Some(ch) = self.clickhouse.as_ref() else {
            return;
        };
        for &record_id in record_ids {
            let res = match kind {
                MeasuredRecordKind::Incident => {
                    self.refresh_incident_builtin_metrics(service, ch, project_id, record_id)
                        .await
                }
                MeasuredRecordKind::Alert => {
                    self.refresh_alert_builtin_metrics(service, ch, project_id, record_id)
                        .await
                }
                MeasuredRecordKind::ScheduledMaintenance => Ok(()),
            };
            if let Err(err) = res {
                tracing::error!(
                    table = kind.table_name(),
                    project_id = %project_id,
                    record_id = %record_id,
                    error = %err,
                    "Failed to refresh built-in analytics metrics"
                );
            }
        }
    }

    async fn record_incident_severity_change(
        &self,
        project_id: Uuid,
        incident_id: Uuid,
        new_severity_id: Uuid,
    ) {
        let Some(ch) = self.clickhouse.as_ref() else {
            return;
        };
        let Ok(Some(ctx)) = self
            .load_incident_base_context(project_id, incident_id)
            .await
        else {
            return;
        };
        let sev_name: Option<String> = sqlx::query_scalar(
            r#"SELECT "name" FROM "IncidentSeverity"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(new_severity_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let mut attrs = ctx.base_attributes;
        attrs.insert("newIncidentSeverityId".into(), new_severity_id.to_string());
        attrs.insert(
            "newIncidentSeverityName".into(),
            sev_name.unwrap_or_default(),
        );
        let retention = i64::from(retention_days(&self.pool).await);
        let pt = point(
            INCIDENT_SEVERITY_CHANGE,
            &format!("severity-change:{}", Uuid::new_v4()),
            Utc::now(),
            1.0,
            attrs,
        );
        if let Err(err) = insert_mutable_metric_points(
            ch,
            &project_id.to_string(),
            "Incident",
            &incident_id.to_string(),
            &[pt],
            retention,
        )
        .await
        {
            tracing::error!(
                project_id = %project_id,
                incident_id = %incident_id,
                error = %err,
                "Failed to emit incident severity-change metric"
            );
        }
    }

    async fn record_incident_milestone_metric(
        &self,
        project_id: Uuid,
        incident_id: Uuid,
        milestone: IncidentAnalyticsMilestone,
    ) {
        let Some(ch) = self.clickhouse.as_ref() else {
            return;
        };
        let Ok(Some(ctx)) = self
            .load_incident_base_context(project_id, incident_id)
            .await
        else {
            return;
        };
        let retention = i64::from(retention_days(&self.pool).await);
        let pt = match milestone {
            IncidentAnalyticsMilestone::RootCausePosted => {
                let now = Utc::now();
                let start = ctx.created_at.or(ctx.declared_at).unwrap_or(now);
                let mut attrs = ctx.base_attributes;
                attrs.insert("aiInvestigated".into(), "true".into());
                point(
                    INCIDENT_TIME_TO_RCA,
                    INCIDENT_TIME_TO_RCA,
                    now,
                    diff_seconds(now, start),
                    attrs,
                )
            }
            IncidentAnalyticsMilestone::PostmortemPosted { posted_at } => {
                let Ok((state_def, state_rows)) =
                    self.load_state_rows("IncidentState", project_id).await
                else {
                    return;
                };
                let timelines: Vec<(Uuid, Option<DateTime<Utc>>)> = sqlx::query_as(
                    r#"SELECT "incidentStateId", "startsAt" FROM "IncidentStateTimeline"
                       WHERE "incidentId" = $1 AND "deletedAt" IS NULL
                       ORDER BY "startsAt" ASC NULLS LAST, "_id" ASC"#,
                )
                .bind(incident_id)
                .fetch_all(&self.pool)
                .await
                .unwrap_or_default();
                let Some(resolved_at) = timelines
                    .into_iter()
                    .find(|t| {
                        state_reached(state_def, &state_rows, &t.0.to_string())
                            == Some("isResolvedState")
                    })
                    .and_then(|t| t.1)
                else {
                    return;
                };
                point(
                    INCIDENT_POSTMORTEM_TIME,
                    INCIDENT_POSTMORTEM_TIME,
                    posted_at,
                    diff_seconds(posted_at, resolved_at),
                    ctx.base_attributes,
                )
            }
        };
        if let Err(err) = insert_mutable_metric_points(
            ch,
            &project_id.to_string(),
            "Incident",
            &incident_id.to_string(),
            &[pt],
            retention,
        )
        .await
        {
            tracing::error!(
                project_id = %project_id,
                incident_id = %incident_id,
                error = %err,
                "Failed to emit incident milestone metric"
            );
        }
    }

    async fn tombstone_deleted_records(
        &self,
        kind: MeasuredRecordKind,
        project_id: Uuid,
        record_ids: &[Uuid],
    ) {
        if record_ids.is_empty() {
            return;
        }
        let Some(ch) = self.clickhouse.as_ref() else {
            return;
        };
        let table = kind.table_name();
        let measurement_sql = format!(
            r#"SELECT "metricName" FROM "{table}Measurement"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "metricName" IS NOT NULL"#
        );
        let mut names: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(measurement_sql))
            .bind(project_id)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|n: &String| !n.is_empty())
            .collect();
        match kind {
            MeasuredRecordKind::Incident => {
                names.extend(ALL_INCIDENT_METRIC_NAMES.iter().map(|s| (*s).to_string()));
            }
            MeasuredRecordKind::Alert => {
                names.extend(ALL_ALERT_METRIC_NAMES.iter().map(|s| (*s).to_string()));
            }
            MeasuredRecordKind::ScheduledMaintenance => {}
        }
        if names.is_empty() {
            return;
        }
        let retention = i64::from(retention_days(&self.pool).await);
        let pid = project_id.to_string();
        for &record_id in record_ids {
            if let Err(err) = replace_entity_mutable_metrics(
                ch,
                &pid,
                table,
                &record_id.to_string(),
                &names,
                &[],
                retention,
            )
            .await
            {
                tracing::error!(
                    table,
                    project_id = %project_id,
                    record_id = %record_id,
                    error = %err,
                    "Failed to tombstone mutable analytics metrics for deleted record"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_ch::testing::fresh_clickhouse;
    use ou_db_ch::{ChParamType, QuerySettings, Statement};
    use ou_db_pg::testing::fresh_pool;
    use ou_db_pg::{find_table, InteractionProps, PgHookRegistry, PgServiceConfig, SqlxPgExecutor};
    use ou_domain_incidents::hooks::{
        register_model_hooks, FormFollowUpStateChangeNotifier, FormFollowUpStateChangeRelay,
        IncidentsHookDeps,
    };
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    #[derive(Debug, Default)]
    struct RecordingFormFollowUpNotifier {
        events: Mutex<Vec<(String, String, String, String)>>,
    }

    #[async_trait]
    impl FormFollowUpStateChangeNotifier for RecordingFormFollowUpNotifier {
        async fn notify_state_change(
            &self,
            project_id: &str,
            record_type: &str,
            record_id: &str,
            state_id: &str,
        ) {
            if let Ok(mut guard) = self.events.lock() {
                guard.push((
                    project_id.to_owned(),
                    record_type.to_owned(),
                    record_id.to_owned(),
                    state_id.to_owned(),
                ));
            }
        }
    }

    async fn count_live_mutable_metric(
        ch: &ClickHouseClient,
        project_id: Uuid,
        entity_id: Uuid,
        metric_name: &str,
    ) -> TestResult<u64> {
        let mut stmt = Statement::from_sql(
            "SELECT count() AS cnt FROM (SELECT metricPointId, argMax(isDeleted, version) AS isDeleted FROM ",
        );
        stmt.push_identifier(ch.database());
        stmt.push_sql(".MutableMetricItem WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id.to_string());
        stmt.push_sql(" AND primaryEntityId = ");
        stmt.push_param(ChParamType::String, entity_id.to_string());
        stmt.push_sql(" AND name = ");
        stmt.push_param(ChParamType::String, metric_name.to_string());
        stmt.push_sql(" GROUP BY metricPointId HAVING isDeleted = false)");
        let rows = ch
            .query_statement_json_values(&stmt, &QuerySettings::default())
            .await?;
        let cnt = rows
            .first()
            .and_then(|r| r.get("cnt"))
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            })
            .unwrap_or(0);
        Ok(cnt)
    }

    #[tokio::test]
    async fn live_sink_emits_incident_metrics_tombstones_and_form_follow_up_fires_only_on_move(
    ) -> TestResult {
        let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
        let (_ch_guard, ch) = ou_testkit::or_skip!(fresh_clickhouse().await?);

        let project_id = Uuid::new_v4();
        let created_state_id = Uuid::new_v4();
        let resolved_state_id = Uuid::new_v4();
        let sev1_id = Uuid::new_v4();
        let sev2_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Sink Test', $2)"#,
        )
        .bind(project_id)
        .bind(format!("sink-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
               VALUES ($1, 1, $3, 'Investigating', 'investigating', '#ef4444', 1, true, false),
                      ($2, 1, $3, 'Resolved', 'resolved', '#22c55e', 2, false, true)"#,
        )
        .bind(created_state_id)
        .bind(resolved_state_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $3, 'Sev 1', 'sev-1', '#dc2626', 1),
                      ($2, 1, $3, 'Sev 2', 'sev-2', '#f59e0b', 2)"#,
        )
        .bind(sev1_id)
        .bind(sev2_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let form_relay = FormFollowUpStateChangeRelay::new();
        let recorder = Arc::new(RecordingFormFollowUpNotifier::default());
        assert!(form_relay.fill(Arc::clone(&recorder) as Arc<dyn FormFollowUpStateChangeNotifier>));

        let sink = Arc::new(LiveMeasurementAndAnalyticsSink::new(
            pool.clone(),
            Some(ch.clone()),
        ));
        let mut hooks = PgHookRegistry::new();
        let deps = IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_measurement_and_analytics_sink(sink)
            .with_form_follow_up_state_changes(form_relay);
        register_model_hooks(&mut hooks, &deps)?;

        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let root = InteractionProps::root();
        let inc_tbl = find_table("Incident").ok_or("Incident table missing")?;
        let tl_tbl =
            find_table("IncidentStateTimeline").ok_or("IncidentStateTimeline table missing")?;

        let mut inc_data = serde_json::Map::new();
        inc_data.insert("projectId".into(), json!(project_id.to_string()));
        inc_data.insert("title".into(), json!("Checkout down"));
        inc_data.insert(
            "currentIncidentStateId".into(),
            json!(created_state_id.to_string()),
        );
        inc_data.insert("incidentSeverityId".into(), json!(sev1_id.to_string()));
        let created = service
            .create(inc_tbl, inc_data, &root, Vec::new())
            .await?
            .record;
        let incident_id = Uuid::parse_str(
            created
                .get("_id")
                .and_then(Value::as_str)
                .ok_or("missing incident _id")?,
        )?;

        // Initial state creation MUST NOT fire form follow-up state change emails.
        assert!(recorder
            .events
            .lock()
            .map(|g| g.is_empty())
            .unwrap_or(false));
        assert_eq!(
            count_live_mutable_metric(&ch, project_id, incident_id, INCIDENT_COUNT).await?,
            1
        );

        // Moving to Resolved fires form follow-up notification AND writes MTTR + duration + time-in-state.
        let mut tl_data = serde_json::Map::new();
        tl_data.insert("projectId".into(), json!(project_id.to_string()));
        tl_data.insert("incidentId".into(), json!(incident_id.to_string()));
        tl_data.insert(
            "incidentStateId".into(),
            json!(resolved_state_id.to_string()),
        );
        tl_data.insert(
            "startsAt".into(),
            json!((Utc::now() + chrono::Duration::seconds(60)).to_rfc3339()),
        );
        let _ = service.create(tl_tbl, tl_data, &root, Vec::new()).await?;

        let recorded = recorder
            .events
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, project_id.to_string());
        assert_eq!(recorded[0].1, "Incident");
        assert_eq!(recorded[0].2, incident_id.to_string());
        assert_eq!(recorded[0].3, resolved_state_id.to_string());
        assert_eq!(
            count_live_mutable_metric(&ch, project_id, incident_id, INCIDENT_TTR).await?,
            1
        );
        assert_eq!(
            count_live_mutable_metric(&ch, project_id, incident_id, INCIDENT_TIME_IN_STATE).await?,
            1
        );

        // Severity update emits severity-change metric; deleting the incident tombstones all points.
        let mut sev_update = serde_json::Map::new();
        sev_update.insert("incidentSeverityId".into(), json!(sev2_id.to_string()));
        let mut query = serde_json::Map::new();
        query.insert("_id".into(), json!(incident_id.to_string()));
        service
            .update_one_by(inc_tbl, query.clone(), sev_update, &root)
            .await?;
        assert_eq!(
            count_live_mutable_metric(&ch, project_id, incident_id, INCIDENT_SEVERITY_CHANGE)
                .await?,
            1
        );

        service
            .delete_one_by_id(inc_tbl, incident_id, false, &root)
            .await?;
        assert_eq!(
            count_live_mutable_metric(&ch, project_id, incident_id, INCIDENT_COUNT).await?,
            0
        );
        assert_eq!(
            count_live_mutable_metric(&ch, project_id, incident_id, INCIDENT_TTR).await?,
            0
        );
        assert_eq!(
            count_live_mutable_metric(&ch, project_id, incident_id, INCIDENT_SEVERITY_CHANGE)
                .await?,
            0
        );
        Ok(())
    }
}
