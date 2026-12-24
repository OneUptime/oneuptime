//! An investigation reads the code repositories that its AI rules name (#17975): of a run whose
//! model lists them, what it was told.

use std::sync::Arc;

use ou_ai::MessageRole;
use ou_db_pg::workspace_messaging::WorkspaceRecord;
use serde_json::json;
use uuid::Uuid;

use super::{Failure, ScriptedModel, Step, TestResult, World};

const REPOSITORIES: [&str; 2] = ["checkout-code", "payroll-code"];

impl World {
    /// Connects the code repositories `names`: their ids.
    async fn repositories(&self, names: [&str; 2]) -> Result<[Uuid; 2], Failure> {
        let mut ids = [Uuid::nil(); 2];
        for (id, name) in ids.iter_mut().zip(names) {
            *id = sqlx::query_scalar(
                r#"INSERT INTO "CodeRepository" (version, "projectId", name, slug,
                       "repositoryHostedAt", "organizationName", "repositoryName")
                   VALUES (1, $1, $2, $2, 'GitHub', 'acme', $2) RETURNING "_id""#,
            )
            .bind(self.project)
            .bind(name)
            .fetch_one(&self.pool)
            .await?;
        }
        Ok(ids)
    }

    /// An AI rule that investigates the project's `trigger`s, and names `repository`.
    async fn rule_naming(&self, trigger: &str, repository: Uuid) -> TestResult {
        sqlx::query(
            r#"WITH rule AS (
                   INSERT INTO "AutoRemediationRule" (version, "projectId", name,
                          "triggerEntityType", investigates, fixes)
                   VALUES (1, $1, $2, $2, TRUE, FALSE) RETURNING "_id")
               INSERT INTO "AutoRemediationRuleCodeRepository"
                      ("autoRemediationRuleId", "codeRepositoryId")
               SELECT "_id", $3 FROM rule"#,
        )
        .bind(self.project)
        .bind(trigger)
        .bind(repository)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Triages a new exception, as a worker that claimed the run does.
    pub(super) async fn triage(&self, model: &Arc<ScriptedModel>) -> TestResult {
        let run: Uuid = sqlx::query_scalar(
            r#"WITH insight AS (
                   INSERT INTO "AIInsight" (version, "projectId", "insightType", status, severity,
                          fingerprint, title, "detailMarkdown", "firstSeenAt", "lastSeenAt")
                   VALUES (1, $1, 'NewException', 'ActionRequired', 'High', $2,
                          'New exception: Session expired', 'Seen 12 times.', now(), now())
                   RETURNING "_id")
               INSERT INTO "AIRun" (version, "projectId", "runType", status,
                      "triggeredByAiInsightId")
               SELECT 1, $1, 'Investigation', 'Queued', "_id" FROM insight RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(Uuid::new_v4().to_string())
        .fetch_one(&self.pool)
        .await?;
        self.work_off(run, model).await
    }
}

/// A model that lists the project's code repositories before it reports.
fn that_lists() -> Arc<ScriptedModel> {
    ScriptedModel::following(
        [Step::Tool("list_code_repositories", json!({}))],
        "NO_CODE_FIX",
    )
}

/// Which of [`REPOSITORIES`] the model was told of.
fn listed(model: &ScriptedModel) -> Vec<&'static str> {
    let asked = model.asked.lock();
    let told: String = asked
        .iter()
        .flatten()
        .filter(|message| message.role == MessageRole::Tool)
        .map(|message| message.content.as_str())
        .collect();
    REPOSITORIES
        .into_iter()
        .filter(|name| told.contains(name))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_investigation_lists_the_code_repositories_its_rules_name() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let [checkout, payroll] = world.repositories(REPOSITORIES).await?;
    let records: [WorkspaceRecord; 2] = [
        world.incident("Checkout is down", false).await?,
        world.alert("Checkout is slow").await?,
    ];

    // With no rule set up, every connected one.
    for record in &records {
        let model = that_lists();
        world.investigate(record, &model).await?;
        assert_eq!(listed(&model), REPOSITORIES, "{record:?}");
    }
    let model = that_lists();
    world.triage(&model).await?;
    assert_eq!(listed(&model), REPOSITORIES);

    // Each by the rules of its own kind.
    world.rule_naming("Incident", checkout).await?;
    world.rule_naming("Alert", payroll).await?;
    world.rule_naming("Exception", checkout).await?;
    for (record, named) in records.iter().zip(["checkout-code", "payroll-code"]) {
        let model = that_lists();
        world.investigate(record, &model).await?;
        assert_eq!(listed(&model), [named], "{record:?}");
    }
    let model = that_lists();
    world.triage(&model).await?;
    assert_eq!(listed(&model), ["checkout-code"]);
    Ok(())
}
