//! What the incident and the alert are about, and what fixes them: a monitor, the runbooks, and
//! the rules that run them without asking.

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{TestResult, World};

impl World {
    /// A monitor of the incident and the alert that is down.
    pub async fn monitor_down(&self) -> TestResult<Uuid> {
        for (name, priority, is_up) in [("Operational", 1, true), ("Offline", 2, false)] {
            sqlx::query(
                r##"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority,
                       "isOperationalState", "isOfflineState")
                   VALUES (1, $1, $2, lower($2), '#22c55e', $3, $4, NOT $4)"##,
            )
            .bind(self.project_id)
            .bind(name)
            .bind(priority)
            .bind(is_up)
            .execute(&self.pool)
            .await?;
        }
        let monitor_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType",
                   "currentMonitorStatusId")
               SELECT 1, $1, 'Checkout', 'checkout', 'Website', "_id"
               FROM "MonitorStatus" WHERE "projectId" = $1 AND name = 'Offline'
               RETURNING "_id""#,
        )
        .bind(self.project_id)
        .fetch_one(&self.pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(self.incident_id)
            .bind(monitor_id)
            .execute(&self.pool)
            .await?;
        sqlx::query(r#"UPDATE "Alert" SET "monitorId" = $2 WHERE "_id" = $1"#)
            .bind(self.alert_id)
            .bind(monitor_id)
            .execute(&self.pool)
            .await?;
        Ok(monitor_id)
    }

    /// The monitor is operational again.
    pub async fn bring_up(&self, monitor_id: Uuid) -> TestResult {
        sqlx::query(
            r#"UPDATE "Monitor" SET "currentMonitorStatusId" = s."_id"
               FROM "MonitorStatus" s
               WHERE "Monitor"."_id" = $1 AND s."projectId" = "Monitor"."projectId"
                 AND s.name = 'Operational'"#,
        )
        .bind(monitor_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A runbook of one Bash step.
    pub async fn runbook(&self, name: &str) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "Runbook" (version, "projectId", name, slug, "isEnabled", steps)
               VALUES (1, $1, $2, $3, TRUE, $4) RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(name)
        .bind(format!("runbook-{}", Uuid::new_v4().simple()))
        .bind(json!([{
            "id": "0d2c1f6a-0000-4000-8000-000000000001",
            "stepType": "Bash",
            "title": "Run it",
            "order": 1,
            "config": { "script": "systemctl restart checkout" }
        }]))
        .fetch_one(&self.pool)
        .await?)
    }

    /// A rule of `entity` that runs `runbook` without asking, and resolves the record once it
    /// helped when `resolves`.
    pub async fn runbook_rule(
        &self,
        entity: &str,
        name: &str,
        runbook_id: Uuid,
        resolves: bool,
    ) -> TestResult<Uuid> {
        let rule_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "isEnabled",
                   "fixes", "executionMode", "remediationAction", "triggerEntityType",
                   "verificationWindowMinutes", "autoResolveOnVerifiedRecovery")
               VALUES (1, $1, $2, TRUE, TRUE, 'FullAuto', 'Runbooks', $3, 20, $4)
               RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(name)
        .bind(entity)
        .bind(resolves)
        .fetch_one(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AutoRemediationRuleRunbook" ("autoRemediationRuleId", "runbookId")
               VALUES ($1, $2)"#,
        )
        .bind(rule_id)
        .bind(runbook_id)
        .execute(&self.pool)
        .await?;
        Ok(rule_id)
    }

    /// Ends the runbook run of the fix `id` with `status` at `at`, as the runbook engine does.
    pub async fn end_runbook(&self, id: Uuid, status: &str, at: DateTime<Utc>) -> TestResult {
        let ended = sqlx::query(
            r#"UPDATE "RunbookExecution" e
               SET "status" = $2, "startedAt" = $3 - interval '30 seconds', "completedAt" = $3
               FROM "AutoRemediationSuggestion" s
               WHERE s."_id" = $1 AND e."_id" = s."runbookExecutionId""#,
        )
        .bind(id)
        .bind(status)
        .bind(at)
        .execute(&self.pool)
        .await?;
        assert_eq!(ended.rows_affected(), 1, "the fix has a run");
        Ok(())
    }

    /// Every run of the runbook `id`, as JSON.
    pub async fn runs_of_runbook(&self, id: Uuid) -> TestResult<Vec<Value>> {
        Ok(sqlx::query_scalar(
            r#"SELECT to_jsonb(e) FROM "RunbookExecution" e WHERE e."runbookId" = $1"#,
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// How many jobs wait to run the runbook run `id`.
    pub async fn queued_runs(&self, id: &str) -> TestResult<i64> {
        Ok(sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "ou_jobs"
               WHERE queue = 'Runbook' AND status = 'queued'
                 AND payload ->> 'runbookExecutionId' = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The states the incident went through: each state's name, and why.
    pub async fn incident_states(&self) -> TestResult<Vec<(String, Option<String>)>> {
        self.states("Incident", "incident", self.incident_id).await
    }

    /// The states the alert went through.
    pub async fn alert_states(&self) -> TestResult<Vec<(String, Option<String>)>> {
        self.states("Alert", "alert", self.alert_id).await
    }

    async fn states(
        &self,
        table: &str,
        column: &str,
        id: Uuid,
    ) -> TestResult<Vec<(String, Option<String>)>> {
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT s.name, t."rootCause" FROM "{table}StateTimeline" t
               INNER JOIN "{table}State" s ON s."_id" = t."{column}StateId"
               WHERE t."{column}Id" = $1 ORDER BY t."startsAt""#
        )))
        .bind(id)
        .fetch_all(&self.pool)
        .await?)
    }
}
