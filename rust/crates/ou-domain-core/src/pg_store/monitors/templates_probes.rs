//! Monitor templates, template changes, monitor groups, probes, packet captures, and
//! audit-log helpers for PostgreSQL `MonitorStore`.

use super::super::{
    at, failed, flag, id_of, ms_of, optional_id, required_id, required_ids, text, unsigned,
    PgCoreStore, SYSTEM_ACTOR,
};
use super::helpers::*;
use crate::state::{
    AuditLogEntry, GlobalProbeMove, GlobalRunnerRecord, MonitorGroupRecord,
    MonitorTemplateChangeRecord, MonitorTemplateRecord, PacketCaptureRecord, ProbeRecord,
};
use crate::DomainError;
use chrono::{DateTime, Utc};
use ou_db_pg::AuditEvent;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::atomic::Ordering;
use uuid::Uuid;

impl PgCoreStore {
    pub(super) async fn get_monitor_template_impl(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateRecord>, DomainError> {
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "templateName", "monitorType", "monitorSteps",
                      "monitoringInterval", "minimumProbeAgreement", "customFields"
               FROM "MonitorTemplate"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id_of(id))
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        Ok(Some(MonitorTemplateRecord {
            id: id.to_string(),
            project_id: row
                .try_get::<Uuid, _>("projectId")
                .map_err(failed)?
                .to_string(),
            name: text(&row, "templateName").map_err(failed)?,
            monitor_type: text(&row, "monitorType").map_err(failed)?,
            monitor_steps: row.try_get("monitorSteps").map_err(failed)?,
            monitoring_interval: row.try_get("monitoringInterval").map_err(failed)?,
            minimum_probe_agreement: row.try_get("minimumProbeAgreement").map_err(failed)?,
            custom_fields: row.try_get("customFields").map_err(failed)?,
            linked_monitor_ids: self
                .ids_for(
                    r#"SELECT "_id" FROM "Monitor" WHERE "monitorTemplateId" = $1
                       AND "deletedAt" IS NULL ORDER BY "createdAt", "_id""#,
                    id,
                )
                .await?,
            last_synced_at_ms: None,
            label_ids: self
                .ids_for(
                    r#"SELECT "labelId" FROM "MonitorTemplateLabel"
                       WHERE "monitorTemplateId" = $1 ORDER BY "labelId""#,
                    id,
                )
                .await?,
        }))
    }

    pub(super) async fn upsert_monitor_template_impl(
        &self,
        template: MonitorTemplateRecord,
    ) -> Result<(), DomainError> {
        let id = required_id(&template.id)?;
        let labels = required_ids(&template.label_ids)?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        sqlx::query(
            r#"UPDATE "MonitorTemplate" SET "templateName" = $2,
                "monitorSteps" = COALESCE($3, "monitorSteps"),
                "monitoringInterval" = COALESCE($4, "monitoringInterval"),
                "minimumProbeAgreement" = COALESCE($5, "minimumProbeAgreement"),
                "customFields" = COALESCE($6, "customFields"),
                "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1
                 AND ("templateName", "monitorSteps", "monitoringInterval", "minimumProbeAgreement", "customFields")
                   IS DISTINCT FROM ($2, COALESCE($3, "monitorSteps"), COALESCE($4, "monitoringInterval"),
                     COALESCE($5, "minimumProbeAgreement"), COALESCE($6, "customFields"))"#,
        )
        .bind(id)
        .bind(&template.name)
        .bind(template.monitor_steps.clone())
        .bind(template.monitoring_interval.clone())
        .bind(template.minimum_probe_agreement)
        .bind(template.custom_fields.clone())
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        sqlx::query(
            r#"DELETE FROM "MonitorTemplateLabel" WHERE "monitorTemplateId" = $1
               AND NOT ("labelId" = ANY($2))"#,
        )
        .bind(id)
        .bind(&labels)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        sqlx::query(
            r#"INSERT INTO "MonitorTemplateLabel" ("monitorTemplateId", "labelId")
               SELECT $1, l FROM unnest($2::uuid[]) AS l ON CONFLICT DO NOTHING"#,
        )
        .bind(id)
        .bind(&labels)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)
    }

    pub(super) async fn get_monitor_template_change_impl(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateChangeRecord>, DomainError> {
        let query =
            format!(r#"{SELECT_TEMPLATE_CHANGE_COLS} WHERE "_id" = $1 AND "deletedAt" IS NULL"#);
        let row = sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
            .bind(id_of(id))
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        row.as_ref().map(change_from).transpose().map_err(failed)
    }

    pub(super) async fn list_monitor_template_changes_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorTemplateChangeRecord>, DomainError> {
        let query = format!(
            r#"{SELECT_TEMPLATE_CHANGE_COLS} WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, "_id" DESC"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
            .bind(id_of(project_id))
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        rows.iter()
            .map(change_from)
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    pub(super) async fn upsert_monitor_template_change_impl(
        &self,
        change: MonitorTemplateChangeRecord,
    ) -> Result<(), DomainError> {
        let id = required_id(&change.id)?;
        let project = required_id(&change.project_id)?;
        let template = optional_id(
            (!change.monitor_template_id.is_empty()).then_some(change.monitor_template_id.as_str()),
        )?;
        let auto_import_rule_id = optional_id(change.auto_import_rule_id.as_deref())?;
        let network_alert_policy_id = optional_id(change.network_alert_policy_id.as_deref())?;
        let retry_of_change_id = optional_id(change.retry_of_change_id.as_deref())?;
        let settings_json = json!({
            "kind": change.settings.kind.to_ascii_lowercase(),
            "applyTemplateSettings": change.settings.apply_template_settings,
            "clearTemplateSettings": change.settings.clear_template_settings,
            "deleteTemplateWhenDone": change.settings.delete_template_when_done,
        });
        let mut results_json = json!({
            "processedCount": change.results.len(),
            "lines": change.results,
            "isTemplateDeleted": change.is_template_deleted,
        });
        if let Some(linked) = change.template_still_linked_count {
            results_json["templateStillLinkedCount"] = json!(linked);
        }
        if let Some(reason) = &change.template_delete_error {
            results_json["templateDeleteError"] = json!(reason);
        }
        if change.is_auto_import_rule_pointed {
            results_json["isAutoImportRulePointed"] = json!(true);
        }
        if let Some(left) = change.auto_import_rule_monitors_left_count {
            results_json["autoImportRuleMonitorsLeftCount"] = json!(left);
        }
        if let Some(reason) = &change.auto_import_rule_error {
            results_json["autoImportRuleError"] = json!(reason);
        }
        let progress_json = change.progress.clone().unwrap_or_else(|| {
            json!({
                "total": change.target_monitor_ids.len(),
                "processed": 0,
                "changed": 0,
                "unchanged": 0,
                "skipped": 0,
                "failed": 0,
                "notReached": 0,
                "resolvedIncidents": 0,
                "resolvedAlerts": 0,
            })
        });
        sqlx::query(UPSERT_TEMPLATE_CHANGE)
            .bind(id)
            .bind(project)
            .bind(template)
            .bind(change.monitor_template_name.clone())
            .bind(&change.status)
            .bind(settings_json)
            .bind(Value::from(change.target_monitor_ids.clone()))
            .bind(results_json)
            .bind(progress_json)
            .bind(change.error.clone())
            .bind(change.stop_requested_at_ms.and_then(at))
            .bind(auto_import_rule_id)
            .bind(change.auto_import_rule_name.clone())
            .bind(retry_of_change_id)
            .bind(change.started_at_ms.and_then(at))
            .bind(change.completed_at_ms.and_then(at))
            .bind(SYSTEM_ACTOR)
            .bind(change.created_at_ms.and_then(at))
            .bind(network_alert_policy_id)
            .bind(change.network_alert_policy_name.clone())
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }

    pub(super) async fn get_monitor_group_impl(
        &self,
        id: &str,
    ) -> Result<Option<MonitorGroupRecord>, DomainError> {
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "name" FROM "MonitorGroup"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id_of(id))
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        Ok(Some(MonitorGroupRecord {
            id: id.to_string(),
            project_id: row
                .try_get::<Uuid, _>("projectId")
                .map_err(failed)?
                .to_string(),
            name: text(&row, "name").map_err(failed)?,
            monitor_ids: self
                .ids_for(
                    r#"SELECT "monitorId" FROM "MonitorGroupResource"
                       WHERE "monitorGroupId" = $1 AND "deletedAt" IS NULL
                       ORDER BY "createdAt", "_id""#,
                    id,
                )
                .await?,
            label_ids: self
                .ids_for(
                    r#"SELECT "labelId" FROM "MonitorGroupLabel" WHERE "monitorGroupId" = $1
                       ORDER BY "labelId""#,
                    id,
                )
                .await?,
        }))
    }

    pub(super) async fn get_probe_impl(
        &self,
        id: &str,
    ) -> Result<Option<ProbeRecord>, DomainError> {
        let query = format!(r#"{SELECT_PROBE_COLS} WHERE "_id" = $1 AND "deletedAt" IS NULL"#);
        let row = sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
            .bind(id_of(id))
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        let Some(mut probe) = row.as_ref().map(probe_from).transpose().map_err(failed)? else {
            return Ok(None);
        };
        enrich_probe_from_valkey(self, &mut probe).await;
        Ok(Some(probe))
    }

    pub(super) async fn list_probes_impl(&self) -> Result<Vec<ProbeRecord>, DomainError> {
        let query =
            format!(r#"{SELECT_PROBE_COLS} WHERE "deletedAt" IS NULL ORDER BY "createdAt", "_id""#);
        let rows = sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        let mut probes: Vec<ProbeRecord> = rows
            .iter()
            .map(probe_from)
            .collect::<Result<_, _>>()
            .map_err(failed)?;
        for probe in &mut probes {
            enrich_probe_from_valkey(self, probe).await;
        }
        Ok(probes)
    }

    pub(super) async fn list_global_runners_impl(
        &self,
    ) -> Result<Vec<GlobalRunnerRecord>, DomainError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "description", "lastAlive", "canRunRunbooks",
                      "isGlobalRunner", "canRunCodeFixes", "takesCodeFixes", "agentVersion"
               FROM "Runner"
               WHERE "isGlobalRunner" = TRUE AND "deletedAt" IS NULL
               ORDER BY "name" ASC"#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        rows.iter()
            .map(|row| {
                Ok(GlobalRunnerRecord {
                    id: row.try_get::<Uuid, _>("_id")?.to_string(),
                    name: text(row, "name")?,
                    description: row.try_get("description")?,
                    last_alive_ms: ms_of(row, "lastAlive")?,
                    can_run_runbooks: row
                        .try_get::<Option<bool>, _>("canRunRunbooks")?
                        .unwrap_or(true),
                    is_global_runner: flag(row, "isGlobalRunner")?,
                    can_run_code_fixes: row.try_get("canRunCodeFixes")?,
                    takes_code_fixes: row.try_get("takesCodeFixes")?,
                    agent_version: row.try_get("agentVersion")?,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(failed)
    }

    pub(super) async fn get_probe_device_poll_demand_impl(
        &self,
        probe_id: &str,
    ) -> Result<(u64, f64), DomainError> {
        let Some(pid) = id_of(probe_id) else {
            return Ok((0, 0.0));
        };
        let row = sqlx::query(
            r#"SELECT COUNT(*)::bigint AS "cnt",
                      COALESCE(SUM(1.0 / GREATEST(COALESCE(NULLIF("pollingIntervalInMinutes", 0), 5), 1)), 0.0)::double precision AS "due"
               FROM "NetworkDevice"
               WHERE "probeId" = $1
                 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", false) = false
                 AND COALESCE("isPollingEnabled", true) = true"#,
        )
        .bind(pid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        let cnt: i64 = row.try_get("cnt").map_err(failed)?;
        let due: f64 = row.try_get("due").map_err(failed)?;
        Ok((u64::try_from(cnt.max(0)).unwrap_or(0), due.max(0.0)))
    }

    pub(super) async fn get_packet_capture_impl(
        &self,
        project_id: &str,
        capture_id: &str,
    ) -> Result<Option<PacketCaptureRecord>, DomainError> {
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "interfaceName", "bpfFilter", "probeId",
               "networkDeviceId", "status", "packetCount", "fileId", "stopRequestedAt"
               FROM "PacketCapture"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id_of(capture_id))
        .bind(id_of(project_id))
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        row.as_ref().map(capture_from).transpose().map_err(failed)
    }

    pub(super) async fn record_audit_log_impl(
        &self,
        entry: AuditLogEntry,
    ) -> Result<u64, DomainError> {
        let sequence = self
            .audited
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        if let Some(audit) = &self.audit {
            let (table, operation) = entry
                .action
                .split_once('.')
                .unwrap_or((entry.action.as_str(), ""));
            let by_person = matches!(entry.actor_type.as_str(), "User" | "MasterAdmin");
            audit
                .emit_audit(AuditEvent {
                    table_name: table.to_string(),
                    operation: operation.to_ascii_lowercase(),
                    record_id: entry.item_id.clone(),
                    tenant_id: Some(entry.project_id.clone()),
                    user_id: entry.actor_id.clone().filter(|_| by_person),
                    actor_type: entry.actor_type.clone(),
                    actor_id: entry.actor_id.clone(),
                    api_key_name: None,
                    mcp_client_name: None,
                    workflow_name: None,
                    workflow_run_as_audit: None,
                })
                .await;
        }
        Ok(sequence)
    }

    pub(super) async fn list_audit_logs_impl(&self) -> Result<Vec<AuditLogEntry>, DomainError> {
        Ok(Vec::new())
    }

    pub(super) async fn move_global_probe_monitors_impl(
        &self,
        from: &str,
        to: &str,
        at_ms: i64,
        by_user: Option<&str>,
    ) -> Result<GlobalProbeMove, DomainError> {
        let from = required_id(from)?;
        let to = required_id(to)?;
        let by_user = optional_id(by_user)?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        sqlx::query(GLOBAL_PROBE_MOVE_LOCK_STATEMENT)
            .bind(GLOBAL_PROBE_MOVE_LOCK_KEY)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        let row = sqlx::query(MOVE_GLOBAL_PROBE_MONITORS)
            .bind(from)
            .bind(to)
            .bind(at(at_ms))
            .bind(by_user)
            .bind(MASTER_ADMIN_ACTOR)
            .fetch_one(&mut *tx)
            .await
            .map_err(failed)?;
        let moved = GlobalProbeMove {
            moved_monitor_ids: row.try_get("movedMonitorIds").map_err(failed)?,
            already_on_target: unsigned(&row, "alreadyOnTargetCount").map_err(failed)?,
        };
        tx.commit().await.map_err(failed)?;
        Ok(moved)
    }

    pub(super) async fn count_monitors_without_probe_impl(
        &self,
        probe: &str,
        monitor_types: &[&str],
    ) -> Result<u64, DomainError> {
        let count: i32 = sqlx::query_scalar(COUNT_MONITORS_FOR_GLOBAL_PROBE)
            .bind(required_id(probe)?)
            .bind(monitor_types)
            .fetch_one(&self.pool)
            .await
            .map_err(failed)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    pub(super) async fn add_probe_to_monitors_impl(
        &self,
        probe: &str,
        monitor_types: &[&str],
        limit: u32,
        at_ms: i64,
        by_user: Option<&str>,
    ) -> Result<Vec<String>, DomainError> {
        let probe = required_id(probe)?;
        let by_user = optional_id(by_user)?;
        let mut tx = self.pool.begin().await.map_err(failed)?;
        sqlx::query(GLOBAL_PROBE_MOVE_LOCK_STATEMENT)
            .bind(GLOBAL_PROBE_MOVE_LOCK_KEY)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        let added: Vec<String> = sqlx::query_scalar(ADD_GLOBAL_PROBE_TO_MONITORS)
            .bind(probe)
            .bind(monitor_types)
            .bind(i64::from(limit))
            .bind(at(at_ms))
            .bind(by_user)
            .bind(MASTER_ADMIN_ACTOR)
            .fetch_all(&mut *tx)
            .await
            .map_err(failed)?;
        tx.commit().await.map_err(failed)?;
        Ok(added)
    }

    pub(super) async fn request_packet_capture_stop_impl(
        &self,
        project_id: &str,
        capture_id: &str,
        at_ms: i64,
    ) -> Result<Option<i64>, DomainError> {
        let asked: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(REQUEST_PACKET_CAPTURE_STOP)
            .bind(id_of(capture_id))
            .bind(id_of(project_id))
            .bind(at(at_ms))
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)?;
        Ok(asked.flatten().map(|asked| asked.timestamp_millis()))
    }
}
