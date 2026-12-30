//! A policy pointed at another template moves its monitors there: a change of template of all of
//! them at once (`MonitorTemplateChangeRunner.startForAlertPolicy`), which a job runs and the page
//! of the policies follows.

use super::{db, PolicyEngine};
use ou_db_pg::{find_table, relation_id, DbError, InteractionProps};
use ou_jobs::PgJobQueue;
use ou_workers::executors::monitors::{queue_template_change, stop_template_change};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

/// Monitors one change takes at most (`MAX_MONITORS_PER_TEMPLATE_CHANGE`).
const MAX_MONITORS_PER_TEMPLATE_CHANGE: usize = 10_000;

/// How much of a policy's or a template's name a change keeps.
const MAX_NAME_LENGTH: usize = 100;

impl PolicyEngine<'_> {
    /// Starts moving the policy's monitors that are on another template, of the devices it covers,
    /// to the template it names, with that template's settings; the monitors of a disabled policy
    /// too. `user_id` is who saved the policy. None is started while an earlier change is on its
    /// way to the same template, and one on its way to another is stopped.
    pub async fn start_move_to_template(
        &self,
        policy_id: Uuid,
        user_id: Option<Uuid>,
    ) -> Result<(), DbError> {
        type Policy = (Uuid, Option<String>, Option<Uuid>, Option<Value>);
        let policy: Option<Policy> = sqlx::query_as(
            r#"SELECT "projectId", "name", "monitorTemplateId", "scope" FROM "NetworkAlertPolicy"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(policy_id)
        .fetch_optional(self.pool)
        .await
        .map_err(db)?;
        let Some((project_id, policy_name, Some(template_id), scope)) = policy else {
            return Ok(());
        };
        let unfinished: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "_id", "monitorTemplateId" FROM "MonitorTemplateChange"
               WHERE "projectId" = $1 AND "networkAlertPolicyId" = $2 AND "deletedAt" IS NULL
                 AND "status" IN ('Queued', 'Running')"#,
        )
        .bind(project_id)
        .bind(policy_id)
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        if unfinished.iter().any(|(_, to)| *to == Some(template_id)) {
            return Ok(());
        }
        for (change_id, _) in unfinished {
            stop_template_change(self.pool, change_id)
                .await
                .map_err(db)?;
        }

        let monitors: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "_id", "autoProvisionedNetworkDeviceId" FROM "Monitor"
               WHERE "projectId" = $1 AND "networkAlertPolicyId" = $2 AND "deletedAt" IS NULL
                 AND "monitorTemplateId" IS DISTINCT FROM $3
                 AND "autoProvisionedNetworkDeviceId" IS NOT NULL
               ORDER BY "_id" ASC"#,
        )
        .bind(project_id)
        .bind(policy_id)
        .bind(template_id)
        .fetch_all(self.pool)
        .await
        .map_err(db)?;
        let devices: Vec<Uuid> = monitors.iter().map(|(_, device)| *device).collect();
        let covered = self
            .covered_devices(project_id, scope.as_ref(), Some(&devices))
            .await?;
        let covered: HashSet<Uuid> = covered.into_iter().map(|device| device.id).collect();
        let monitor_ids: Vec<Uuid> = monitors
            .into_iter()
            .filter(|(_, device)| covered.contains(device))
            .map(|(monitor, _)| monitor)
            .take(MAX_MONITORS_PER_TEMPLATE_CHANGE)
            .collect();
        if monitor_ids.is_empty() {
            return Ok(());
        }
        let template_name: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "templateName" FROM "MonitorTemplate"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(template_id)
        .bind(project_id)
        .fetch_optional(self.pool)
        .await
        .map_err(db)?;
        let Some(template_name) = template_name else {
            return Ok(());
        };

        let cut = |name: Option<String>| -> String {
            name.unwrap_or_default()
                .chars()
                .take(MAX_NAME_LENGTH)
                .collect()
        };
        let mut change = Map::from_iter([
            ("projectId".to_string(), json!(project_id)),
            ("status".to_string(), json!("Queued")),
            (
                "settings".to_string(),
                json!({
                    "kind": "link", "applyTemplateSettings": true,
                    "clearTemplateSettings": false, "deleteTemplateWhenDone": false,
                }),
            ),
            ("monitorTemplateId".to_string(), json!(template_id)),
            ("monitorTemplateName".to_string(), json!(cut(template_name))),
            ("networkAlertPolicyId".to_string(), json!(policy_id)),
            (
                "networkAlertPolicyName".to_string(),
                json!(cut(policy_name)),
            ),
            (
                "results".to_string(),
                json!({ "processedCount": 0, "lines": [] }),
            ),
            (
                "progress".to_string(),
                json!({
                    "total": monitor_ids.len(), "processed": 0, "changed": 0, "unchanged": 0,
                    "skipped": 0, "failed": 0, "notReached": 0,
                    "resolvedIncidents": 0, "resolvedAlerts": 0,
                }),
            ),
            ("monitorIds".to_string(), json!(monitor_ids)),
            ("resumeCount".to_string(), json!(0)),
        ]);
        if let Some(user_id) = user_id {
            change.insert("createdByUserId".to_string(), json!(user_id));
        }
        let table = find_table("MonitorTemplateChange")
            .ok_or_else(|| DbError::NotFound("MonitorTemplateChange".to_string()))?;
        let created = self
            .service
            .create(table, change, &InteractionProps::root(), Vec::new())
            .await?;
        let change_id = created.record.get("_id").and_then(relation_id::read);
        let change_id = change_id
            .ok_or_else(|| DbError::Database("a change of template has no id".to_string()))?;
        let queue = PgJobQueue::new(self.pool.clone());
        queue_template_change(&queue, &project_id.to_string(), &change_id)
            .await
            .map_err(|err| DbError::Database(err.to_string()))
    }
}
