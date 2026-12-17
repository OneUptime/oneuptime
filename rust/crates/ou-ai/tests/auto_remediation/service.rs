//! What fixes the incident and the alert: the runbooks, and the rules that run them without
//! asking.

use serde_json::json;
use uuid::Uuid;

use crate::support::{TestResult, World};

impl World {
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
}
