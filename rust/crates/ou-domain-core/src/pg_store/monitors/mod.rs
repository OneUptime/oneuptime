//! PostgreSQL `MonitorStore` implementation split into `helpers`, `series_open_records`,
//! and `templates_probes`.

#[macro_use]
mod helpers;
mod series_open_records;
mod templates_probes;

use self::helpers::*;
use super::{
    at, failed, flag, id_of, optional_id, required_id, required_ids, text, uuid_text, PgCoreStore,
    SYSTEM_ACTOR,
};
use crate::monitor_uptime::{read_status_periods, Span, StatusPeriod};
use crate::shown_image_access::{enrich_props_for_project, is_access_refusal};
use crate::state::{
    AuditLogEntry, AutoImportRuleRecord, CloudEndpointSuggestion, GlobalProbeMove,
    GlobalRunnerRecord, MonitorGroupRecord, MonitorProbeTelemetry, MonitorRecord,
    MonitorStatusRecord, MonitorStatusTimelineRow, MonitorStore, MonitorTemplateChangeRecord,
    MonitorTemplateRecord, PacketCaptureRecord, ProbeRecord, SeriesOpenRecord, MANUAL_MONITOR_TYPE,
};
use crate::DomainError;
use async_trait::async_trait;
use ou_db_pg::{
    announce_update, announce_upsert, find_table, InteractionProps, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use serde_json::{Map, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

#[async_trait]
impl MonitorStore for PgCoreStore {
    async fn get_monitor(&self, id: &str) -> Result<Option<MonitorRecord>, DomainError> {
        let rows = sqlx::query(monitors_where!(r#""_id" = $1"#))
            .bind(id_of(id))
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        Ok(self.monitors_from(rows).await?.pop())
    }

    async fn list_monitors_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorRecord>, DomainError> {
        let rows = sqlx::query(monitors_where!(r#""projectId" = $1"#))
            .bind(id_of(project_id))
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        self.monitors_from(rows).await
    }

    async fn list_monitors_by_name(
        &self,
        project_id: &str,
        monitor_types: &[&str],
    ) -> Result<Vec<MonitorRecord>, DomainError> {
        let rows = sqlx::query(monitors_where!(
            r#""projectId" = $1 AND "monitorType" = ANY($2)"#,
            r#""name", "_id""#
        ))
        .bind(id_of(project_id))
        .bind(monitor_types)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        self.monitors_from(rows).await
    }

    async fn count_active_monitors(&self, project_id: &str) -> Result<u64, DomainError> {
        // `ActiveMonitorLimit.COUNT_STATEMENT`.
        let count: i32 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::int AS "count" FROM "Monitor" WHERE "projectId" = $1 AND "monitorType" <> $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id_of(project_id))
        .bind(MANUAL_MONITOR_TYPE)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    async fn upsert_monitor(&self, monitor: MonitorRecord) -> Result<(), DomainError> {
        let id = required_id(&monitor.id)?;
        let project = required_id(&monitor.project_id)?;
        let status = required_id(&monitor.current_monitor_status_id)?;
        let template = optional_id(monitor.monitor_template_id.as_deref())?;
        let device = optional_id(monitor.network_device_id.as_deref())?;
        let probes = required_ids(&monitor.probe_ids)?;
        let labels = required_ids(&monitor.label_ids)?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        let before: Option<Value> =
            sqlx::query_scalar(r#"SELECT to_jsonb(m) FROM "Monitor" m WHERE m."_id" = $1"#)
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(failed)?;
        let written: Option<Value> = sqlx::query_scalar(UPSERT_MONITOR)
            .bind(id)
            .bind(project)
            .bind(&monitor.name)
            .bind(ou_db_pg::Slug::get_slug(&monitor.name, Some(100)))
            .bind(&monitor.monitor_type)
            .bind(status)
            .bind(monitor.is_monitoring_off)
            .bind(monitor.is_archived)
            .bind(monitor.is_disabled_by_manual_incident)
            .bind(monitor.is_disabled_by_scheduled_maintenance)
            .bind(monitor.monitor_steps.clone())
            .bind(monitor.monitoring_interval.clone())
            .bind(monitor.minimum_probe_agreement)
            .bind(monitor.custom_fields.clone())
            .bind(template)
            .bind(device)
            .bind(SYSTEM_ACTOR)
            .fetch_optional(&mut *tx)
            .await
            .map_err(failed)?;
        sqlx::query(
            r#"DELETE FROM "MonitorProbe" WHERE "monitorId" = $1 AND NOT ("probeId" = ANY($2))"#,
        )
        .bind(id)
        .bind(&probes)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        for probe in &probes {
            sqlx::query(ADD_MONITOR_PROBE)
                .bind(id)
                .bind(probe)
                .bind(SYSTEM_ACTOR)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
        }
        sqlx::query(
            r#"DELETE FROM "MonitorLabel" WHERE "monitorId" = $1 AND NOT ("labelId" = ANY($2))"#,
        )
        .bind(id)
        .bind(&labels)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        sqlx::query(
            r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId")
               SELECT $1, l FROM unnest($2::uuid[]) AS l ON CONFLICT DO NOTHING"#,
        )
        .bind(id)
        .bind(&labels)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)?;
        if let Some(written) = written {
            announce_upsert("Monitor", id, before.as_ref(), &written).await;
        }
        Ok(())
    }

    async fn get_monitor_status(
        &self,
        project_id: &str,
        status_id: &str,
    ) -> Result<Option<MonitorStatusRecord>, DomainError> {
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "color", "isOperationalState",
               "isOfflineState", "priority" FROM "MonitorStatus"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id_of(status_id))
        .bind(id_of(project_id))
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        row.map(|row| {
            Ok(MonitorStatusRecord {
                id: row.try_get::<Uuid, _>("_id")?.to_string(),
                project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
                name: text(&row, "name")?,
                color: text(&row, "color")?,
                is_operational_state: flag(&row, "isOperationalState")?,
                is_offline_state: flag(&row, "isOfflineState")?,
                priority: i64::from(row.try_get::<i32, _>("priority")?),
            })
        })
        .transpose()
        .map_err(failed)
    }

    async fn list_monitor_statuses(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorStatusRecord>, DomainError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "color", "isOperationalState",
               "isOfflineState", "priority" FROM "MonitorStatus"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "priority" ASC, "_id" ASC"#,
        )
        .bind(id_of(project_id))
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        rows.iter()
            .map(|row| {
                Ok(MonitorStatusRecord {
                    id: row.try_get::<Uuid, _>("_id")?.to_string(),
                    project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
                    name: text(row, "name")?,
                    color: text(row, "color")?,
                    is_operational_state: flag(row, "isOperationalState")?,
                    is_offline_state: flag(row, "isOfflineState")?,
                    priority: i64::from(row.try_get::<i32, _>("priority")?),
                })
            })
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn check_caller_can_read_monitor_timeline(
        &self,
        project_id: &str,
        monitor_id: &str,
        props: &InteractionProps,
    ) -> Result<bool, DomainError> {
        if props.is_root || props.is_master_admin {
            return Ok(true);
        }
        let (Some(pid), Some(mid)) = (id_of(project_id), id_of(monitor_id)) else {
            return Ok(true);
        };
        let has_rows: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                SELECT 1 FROM "MonitorStatusTimeline"
                WHERE "projectId" = $1 AND "monitorId" = $2 AND "deletedAt" IS NULL
            )"#,
        )
        .bind(pid)
        .bind(mid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        if !has_rows {
            return Ok(true);
        }
        let Some(table) = find_table("MonitorStatusTimeline") else {
            return Ok(true);
        };
        let enriched = enrich_props_for_project(&self.pool, props, project_id).await?;
        let executor = Arc::new(SqlxPgExecutor::new(self.pool.clone(), None));
        let service = PgService::new(executor, PgServiceConfig::without_key());
        let mut query = Map::new();
        query.insert("projectId".to_string(), Value::String(pid.to_string()));
        query.insert("monitorId".to_string(), Value::String(mid.to_string()));
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        match service
            .find_by(table, query, Some(&select), None, 0, 1, &enriched, false)
            .await
        {
            Ok(res) => Ok(!res.rows.is_empty()),
            Err(err) if is_access_refusal(&err) => Ok(false),
            Err(err) => Err(DomainError::Internal(format!(
                "checking MonitorStatusTimeline caller read scope: {err}"
            ))),
        }
    }

    async fn find_series_open_records(
        &self,
        project_id: &str,
        monitor_id: &str,
        kind: &str,
        fingerprints: &[String],
        props: &InteractionProps,
    ) -> Result<Vec<SeriesOpenRecord>, DomainError> {
        self.find_series_open_records_impl(project_id, monitor_id, kind, fingerprints, props)
            .await
    }

    async fn list_monitor_probe_telemetry(
        &self,
        project_id: &str,
        monitor_ids: &[String],
    ) -> Result<Vec<MonitorProbeTelemetry>, DomainError> {
        self.list_monitor_probe_telemetry_impl(project_id, monitor_ids)
            .await
    }

    async fn suggest_cloud_resources_for_monitor(
        &self,
        project_id: &str,
        monitor_id: &str,
        hosts: &[String],
        props: &InteractionProps,
    ) -> Result<Vec<CloudEndpointSuggestion>, DomainError> {
        self.suggest_cloud_resources_for_monitor_impl(project_id, monitor_id, hosts, props)
            .await
    }

    async fn list_template_blocking_references(
        &self,
        project_id: &str,
        template_id: &str,
    ) -> Result<(Vec<String>, Vec<String>), DomainError> {
        let (Some(pid), Some(tid)) = (id_of(project_id), id_of(template_id)) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let policies: Vec<String> = sqlx::query_scalar(
            r#"SELECT COALESCE("name", '')::text FROM "NetworkAlertPolicy"
               WHERE "projectId" = $1 AND "monitorTemplateId" = $2 AND "deletedAt" IS NULL
               ORDER BY "name" ASC"#,
        )
        .bind(pid)
        .bind(tid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let rules: Vec<String> = sqlx::query_scalar(
            r#"SELECT COALESCE("name", '')::text FROM "NetworkDeviceAutoImportRule"
               WHERE "projectId" = $1 AND "monitorTemplateId" = $2 AND "deletedAt" IS NULL
               ORDER BY "name" ASC"#,
        )
        .bind(pid)
        .bind(tid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok((policies, rules))
    }

    async fn get_auto_import_rule(
        &self,
        project_id: &str,
        rule_id: &str,
    ) -> Result<Option<AutoImportRuleRecord>, DomainError> {
        let (Some(pid), Some(rid)) = (id_of(project_id), id_of(rule_id)) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT r."_id", r."projectId", r."name", r."isExclusion", r."monitorTemplateId",
                      t."templateName", t."monitorType"
               FROM "NetworkDeviceAutoImportRule" r
               LEFT JOIN "MonitorTemplate" t ON t."_id" = r."monitorTemplateId" AND t."deletedAt" IS NULL
               WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
        )
        .bind(rid)
        .bind(pid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(AutoImportRuleRecord {
            id: row.try_get::<Uuid, _>("_id").map_err(failed)?.to_string(),
            project_id: row
                .try_get::<Uuid, _>("projectId")
                .map_err(failed)?
                .to_string(),
            name: text(&row, "name").map_err(failed)?,
            is_exclusion: flag(&row, "isExclusion").map_err(failed)?,
            monitor_template_id: uuid_text(&row, "monitorTemplateId").map_err(failed)?,
            monitor_template_name: row.try_get("templateName").map_err(failed)?,
            monitor_type: row.try_get("monitorType").map_err(failed)?,
            monitor_ids: Vec::new(),
        }))
    }

    async fn list_monitors_for_auto_import_rule(
        &self,
        project_id: &str,
        rule_id: &str,
    ) -> Result<Vec<MonitorRecord>, DomainError> {
        let Some(rule) = self.get_auto_import_rule(project_id, rule_id).await? else {
            return Ok(Vec::new());
        };
        if rule.is_exclusion {
            return Ok(Vec::new());
        }
        let Some(tid) = rule.monitor_template_id.as_deref().and_then(id_of) else {
            return Ok(Vec::new());
        };
        let Some(pid) = id_of(project_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(monitors_where!(
            r#""projectId" = $1 AND "monitorTemplateId" = $2 AND "autoProvisionedNetworkDeviceId" IS NOT NULL AND "networkAlertPolicyId" IS NULL"#
        ))
        .bind(pid)
        .bind(tid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        self.monitors_from(rows).await
    }

    async fn list_monitor_timeline(
        &self,
        monitor_id: &str,
    ) -> Result<Vec<MonitorStatusTimelineRow>, DomainError> {
        let rows = sqlx::query(timeline_of_monitor!(
            r#"COALESCE(t."startsAt", t."createdAt"), t."createdAt", t."_id""#
        ))
        .bind(id_of(monitor_id))
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        rows.iter()
            .map(timeline_row_from)
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn list_status_periods(
        &self,
        monitor_ids: &[String],
        span: Span,
    ) -> Result<Vec<StatusPeriod>, DomainError> {
        read_status_periods(&self.pool, &required_ids(monitor_ids)?, span)
            .await
            .map_err(failed)
    }

    async fn save_monitor_timeline(
        &self,
        monitor_id: &str,
        rows: Vec<MonitorStatusTimelineRow>,
    ) -> Result<(), DomainError> {
        let monitor = required_id(monitor_id)?;
        let kept = rows
            .iter()
            .map(|row| required_id(&row.id))
            .collect::<Result<Vec<_>, _>>()?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        sqlx::query(
            r#"DELETE FROM "MonitorStatusTimeline" WHERE "monitorId" = $1
               AND NOT ("_id" = ANY($2))"#,
        )
        .bind(monitor)
        .bind(&kept)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        for row in &rows {
            write_timeline_row(&mut tx, monitor, row).await?;
        }
        tx.commit().await.map_err(failed)
    }

    async fn set_current_monitor_status(
        &self,
        monitor_id: &str,
        status_id: &str,
    ) -> Result<(), DomainError> {
        let status = required_id(status_id)?;
        let changed: Option<Uuid> = sqlx::query_scalar(
            r#"UPDATE "Monitor" SET "currentMonitorStatusId" = $2, "version" = "version" + 1,
               "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               AND "currentMonitorStatusId" IS DISTINCT FROM $2
               RETURNING "_id""#,
        )
        .bind(id_of(monitor_id))
        .bind(status)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        if let Some(monitor) = changed {
            let (monitors, columns) = ([monitor], ["currentMonitorStatusId"]);
            match &self.records {
                Some(records) => {
                    (records.announce_update("Monitor", &monitors, &columns)).await;
                }
                None => announce_update("Monitor", &monitors, &columns).await,
            }
        }
        Ok(())
    }

    async fn latest_monitor_timeline_row(
        &self,
        monitor_id: &str,
    ) -> Result<Option<MonitorStatusTimelineRow>, DomainError> {
        let row = sqlx::query(timeline_of_monitor!(
            r#"(t."endsAt" IS NULL) DESC, COALESCE(t."startsAt", t."createdAt") DESC,
               t."createdAt" DESC, t."_id" DESC LIMIT 1"#
        ))
        .bind(id_of(monitor_id))
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        row.as_ref()
            .map(timeline_row_from)
            .transpose()
            .map_err(failed)
    }

    async fn append_monitor_timeline_row(
        &self,
        ends: Option<&str>,
        row: MonitorStatusTimelineRow,
    ) -> Result<(), DomainError> {
        let monitor = required_id(&row.monitor_id)?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        let ended: Vec<Uuid> = sqlx::query_scalar(
            r#"UPDATE "MonitorStatusTimeline" SET "endsAt" = GREATEST("startsAt", $2),
               "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "monitorId" = $3
                 AND "endsAt" IS DISTINCT FROM GREATEST("startsAt", $2)
               RETURNING "_id""#,
        )
        .bind(ends.and_then(id_of))
        .bind(at(row.starts_at_ms))
        .bind(monitor)
        .fetch_all(&mut *tx)
        .await
        .map_err(failed)?;
        write_timeline_row(&mut tx, monitor, &row).await?;
        tx.commit().await.map_err(failed)?;
        announce_update("MonitorStatusTimeline", &ended, &["endsAt"]).await;
        Ok(())
    }

    async fn get_monitor_template(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateRecord>, DomainError> {
        self.get_monitor_template_impl(id).await
    }

    async fn upsert_monitor_template(
        &self,
        template: MonitorTemplateRecord,
    ) -> Result<(), DomainError> {
        self.upsert_monitor_template_impl(template).await
    }

    async fn get_monitor_template_change(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateChangeRecord>, DomainError> {
        self.get_monitor_template_change_impl(id).await
    }

    async fn list_monitor_template_changes(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorTemplateChangeRecord>, DomainError> {
        self.list_monitor_template_changes_impl(project_id).await
    }

    async fn upsert_monitor_template_change(
        &self,
        change: MonitorTemplateChangeRecord,
    ) -> Result<(), DomainError> {
        self.upsert_monitor_template_change_impl(change).await
    }

    async fn get_monitor_group(&self, id: &str) -> Result<Option<MonitorGroupRecord>, DomainError> {
        self.get_monitor_group_impl(id).await
    }

    async fn get_probe(&self, id: &str) -> Result<Option<ProbeRecord>, DomainError> {
        self.get_probe_impl(id).await
    }

    async fn list_probes(&self) -> Result<Vec<ProbeRecord>, DomainError> {
        self.list_probes_impl().await
    }

    async fn list_global_runners(&self) -> Result<Vec<GlobalRunnerRecord>, DomainError> {
        self.list_global_runners_impl().await
    }

    async fn get_probe_device_poll_demand(
        &self,
        probe_id: &str,
    ) -> Result<(u64, f64), DomainError> {
        self.get_probe_device_poll_demand_impl(probe_id).await
    }

    async fn get_packet_capture(
        &self,
        project_id: &str,
        capture_id: &str,
    ) -> Result<Option<PacketCaptureRecord>, DomainError> {
        self.get_packet_capture_impl(project_id, capture_id).await
    }

    async fn record_audit_log(&self, entry: AuditLogEntry) -> Result<u64, DomainError> {
        self.record_audit_log_impl(entry).await
    }

    async fn list_audit_logs(&self) -> Result<Vec<AuditLogEntry>, DomainError> {
        self.list_audit_logs_impl().await
    }

    async fn move_global_probe_monitors(
        &self,
        from: &str,
        to: &str,
        at_ms: i64,
        by_user: Option<&str>,
    ) -> Result<GlobalProbeMove, DomainError> {
        self.move_global_probe_monitors_impl(from, to, at_ms, by_user)
            .await
    }

    async fn count_monitors_without_probe(
        &self,
        probe: &str,
        monitor_types: &[&str],
    ) -> Result<u64, DomainError> {
        self.count_monitors_without_probe_impl(probe, monitor_types)
            .await
    }

    async fn add_probe_to_monitors(
        &self,
        probe: &str,
        monitor_types: &[&str],
        limit: u32,
        at_ms: i64,
        by_user: Option<&str>,
    ) -> Result<Vec<String>, DomainError> {
        self.add_probe_to_monitors_impl(probe, monitor_types, limit, at_ms, by_user)
            .await
    }

    async fn request_packet_capture_stop(
        &self,
        project_id: &str,
        capture_id: &str,
        at_ms: i64,
    ) -> Result<Option<i64>, DomainError> {
        self.request_packet_capture_stop_impl(project_id, capture_id, at_ms)
            .await
    }
}
