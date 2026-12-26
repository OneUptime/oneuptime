//! A fix reads the code repositories its AI rule names (#17975), whichever way OneUptime AI
//! works it out: it picks a runbook, writes commands, or goes through the MCP servers.

use ou_ai::{evaluate_rules_for_alert, evaluate_rules_for_incident};
use serde_json::json;
use uuid::Uuid;

use crate::mcp_round::FakeServer;
use crate::plan::{Answer, ScriptedModel};
use crate::support::{TestResult, World};

pub(crate) const REPOSITORIES: [&str; 2] = ["checkout-code", "payroll-code"];

impl World {
    /// Connects [`REPOSITORIES`], and has the rule name the first; the rule may be none.
    pub(crate) async fn code_repositories(&self, rule: Option<Uuid>) -> TestResult {
        let mut first = None;
        for name in REPOSITORIES {
            let id: Uuid = sqlx::query_scalar(
                r#"INSERT INTO "CodeRepository" (version, "projectId", name, slug,
                       "repositoryHostedAt", "organizationName", "repositoryName")
                   VALUES (1, $1, $2, $2, 'Git', 'acme', $2) RETURNING "_id""#,
            )
            .bind(self.project_id)
            .bind(name)
            .fetch_one(&self.pool)
            .await?;
            first = first.or(Some(id));
        }
        if let Some(rule) = rule {
            sqlx::query(
                r#"INSERT INTO "AutoRemediationRuleCodeRepository"
                          ("autoRemediationRuleId", "codeRepositoryId")
                   VALUES ($1, $2)"#,
            )
            .bind(rule)
            .bind(first)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// The runs of the fixes that the project's rules made.
    async fn fix_runs(&self) -> TestResult<Vec<Uuid>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "aiRunId" FROM "AutoRemediationSuggestion"
                WHERE "projectId" = $1 AND "aiRunId" IS NOT NULL"#,
        )
        .bind(self.project_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Works off the only fix's run, with a model that lists the project's code repositories
    /// and then ends: which it was told of.
    async fn repositories_of_the_fix(&self) -> TestResult<Vec<&'static str>> {
        let runs = self.fix_runs().await?;
        let [run] = runs[..] else {
            return Err(format!("the rules made {} fixes", runs.len()).into());
        };
        let model = ScriptedModel::answering(vec![
            Answer::Tool("list_code_repositories", json!({})),
            Answer::Text("**Summary**: Nothing to change.\n\nSelectedRunbook: none".to_string()),
        ]);
        self.work_reaching(run, &model, Some(self.mcp_access()))
            .await?;
        let told = model.tool_answers().concat();
        assert!(told.contains("plain Git repositor"), "{told}");
        Ok(REPOSITORIES
            .into_iter()
            .filter(|name| told.contains(name))
            .collect())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pick_of_a_runbook_reads_the_code_repositories_its_rule_names() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    let restart = world
        .described_runbook("Restart checkout", "Rolls the checkout pods.", true)
        .await?;
    let rule = world
        .picking_rule("Fix checkout", "Suggest", &[restart])
        .await?;
    world.code_repositories(Some(rule)).await?;
    evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    assert_eq!(world.repositories_of_the_fix().await?, ["checkout-code"]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_without_a_rule_reads_every_code_repository() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    world
        .described_runbook("Restart checkout", "Rolls the checkout pods.", true)
        .await?;
    world.code_repositories(None).await?;
    evaluate_rules_for_alert(&world.pool, world.project_id, world.alert_id).await?;
    assert_eq!(world.repositories_of_the_fix().await?, REPOSITORIES);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_by_commands_reads_the_code_repositories_its_rule_names() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    let rule: Uuid = sqlx::query_scalar(
        r#"WITH runner AS (
               INSERT INTO "Runner" (version, "projectId", name, slug, key, "connectionStatus",
                      "lastAlive", "canRunAiCommands")
               VALUES (1, $1, 'ops-runner', $2, $2, 'connected', now(), TRUE) RETURNING "_id")
           INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType",
                  "remediationAction", "executionMode", fixes, "runnerId", "commandAllowlist")
           SELECT 1, $1, 'Restart checkout', 'Incident', 'OneUptimeAI', 'FullAuto', TRUE, "_id",
                  '["systemctl restart api-*"]'::jsonb
             FROM runner RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(format!("ops-runner-{}", Uuid::new_v4().simple()))
    .fetch_one(&world.pool)
    .await?;
    world.code_repositories(Some(rule)).await?;
    evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    assert_eq!(world.repositories_of_the_fix().await?, ["checkout-code"]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_through_the_mcp_servers_reads_the_code_repositories_its_rule_names() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let fake = FakeServer::start().await?;
    let server = world.mcp_server(&fake).await?;
    world.llm_provider().await?;
    let rule = world.mcp_rule("Suggest", &[server]).await?;
    world.code_repositories(Some(rule)).await?;
    evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    assert_eq!(world.repositories_of_the_fix().await?, ["checkout-code"]);
    Ok(())
}
