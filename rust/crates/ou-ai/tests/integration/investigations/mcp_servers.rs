//! An investigation uses the project's MCP servers that its AI rules allow (#18772): of whole
//! runs, which servers the model is offered.

use std::sync::Arc;

use ou_ai::external_mcp::check::ExternalMcpSettings;
use ou_ai::external_mcp::store::PgExternalMcpServerStore;
use ou_ai::external_mcp::toolkit::{ExternalMcpAccess, LIST_MCP_TOOLS};
use ou_ai::MessageRole;
use ou_db_pg::workspace_messaging::WorkspaceRecord;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{Failure, ScriptedModel, Step, TestResult, World};
use crate::runner_calls::{connect_behind_a_runner, run_of_the_next_call};

impl World {
    /// What a run reaches the project's MCP servers with.
    pub(super) fn mcp_access(&self) -> ExternalMcpAccess {
        let executor = SqlxPgExecutor::new(self.pool.clone(), None);
        let service = PgService::new(Arc::new(executor), PgServiceConfig::default());
        ExternalMcpAccess {
            store: Arc::new(PgExternalMcpServerStore::new(
                self.pool.clone(),
                Arc::new(service),
                "investigation-tests",
                None,
            )),
            settings: ExternalMcpSettings::default(),
        }
    }

    /// Connects the MCP server `name`, which no test calls: its id.
    async fn mcp_server(&self, name: &str) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "ExternalMcpServer" (version, "projectId", name, url, "authType",
                   "isEnabled")
               VALUES (1, $1, $2, 'https://mcp.example.com/mcp', 'None', TRUE) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(name)
        .fetch_one(&self.pool)
        .await?)
    }

    /// An AI rule that names `servers`, and investigates the project's `trigger`s or only fixes
    /// them.
    async fn rule_with_servers(
        &self,
        trigger: &str,
        investigates: bool,
        servers: &[Uuid],
    ) -> TestResult {
        sqlx::query(
            r#"WITH rule AS (
                   INSERT INTO "AutoRemediationRule" (version, "projectId", name,
                          "triggerEntityType", investigates, fixes)
                   VALUES (1, $1, $2, $2, $3, NOT $3) RETURNING "_id")
               INSERT INTO "AutoRemediationRuleExternalMcpServer"
                      ("autoRemediationRuleId", "externalMcpServerId")
               SELECT "_id", unnest($4::uuid[]) FROM rule"#,
        )
        .bind(self.project)
        .bind(trigger)
        .bind(investigates)
        .bind(servers)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The MCP servers offered in an investigation of `record`.
    async fn offered_for(&self, record: &WorkspaceRecord) -> Result<Vec<String>, Failure> {
        let model = ScriptedModel::that_reads("NO_CODE_FIX");
        self.investigate(record, &model).await?;
        Ok(offered(&model))
    }

    /// The MCP servers offered in the triage of a new exception.
    async fn offered_for_an_exception(&self) -> Result<Vec<String>, Failure> {
        let model = ScriptedModel::that_reads("NO_CODE_FIX");
        self.triage(&model).await?;
        Ok(offered(&model))
    }
}

/// The MCP servers whose tools the model could call, by name. Its prompt tells of them when
/// there are some.
fn offered(model: &ScriptedModel) -> Vec<String> {
    let servers: Vec<String> = model
        .offered
        .lock()
        .iter()
        .find(|tool| tool.name == "call_mcp_tool")
        .and_then(|tool| tool.input_schema.pointer("/properties/server/enum"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let asked = model.asked.lock();
    let prompt: String = asked
        .iter()
        .flatten()
        .filter(|message| message.role == MessageRole::System)
        .map(|message| message.content.as_str())
        .collect();
    assert_eq!(
        prompt.contains("# External MCP servers"),
        !servers.is_empty(),
        "{prompt}"
    );
    servers
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_investigation_is_offered_the_mcp_servers_its_rules_name() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let records = [
        ("Incident", world.incident("Checkout is down", false).await?),
        ("Alert", world.alert("Checkout is slow").await?),
    ];
    for (_, record) in &records {
        assert!(world.offered_for(record).await?.is_empty(), "{record:?}");
    }
    assert!(world.offered_for_an_exception().await?.is_empty());

    // With no rule set up, every one.
    let cloud = world.mcp_server("cloud").await?;
    let kagent = world.mcp_server("kagent").await?;
    for (_, record) in &records {
        let servers = world.offered_for(record).await?;
        assert_eq!(servers, ["cloud", "kagent"], "{record:?}");
    }
    assert_eq!(world.offered_for_an_exception().await?, ["cloud", "kagent"]);

    // Each by the rules of its own kind.
    world.rule_with_servers("Incident", true, &[cloud]).await?;
    world.rule_with_servers("Alert", true, &[kagent]).await?;
    for ((_, record), named) in records.iter().zip(["cloud", "kagent"]) {
        assert_eq!(world.offered_for(record).await?, [named], "{record:?}");
    }
    // A rule that only fixes exceptions has nobody investigate them.
    world
        .rule_with_servers("Exception", false, &[cloud])
        .await?;
    assert!(world.offered_for_an_exception().await?.is_empty());
    world
        .rule_with_servers("Exception", true, &[kagent])
        .await?;
    assert_eq!(world.offered_for_an_exception().await?, ["kagent"]);

    // One that names none allows them all.
    for (kind, record) in &records {
        world.rule_with_servers(kind, true, &[]).await?;
        let servers = world.offered_for(record).await?;
        assert_eq!(servers, ["cloud", "kagent"], "{record:?}");
    }
    world.rule_with_servers("Exception", true, &[]).await?;
    assert_eq!(world.offered_for_an_exception().await?, ["cloud", "kagent"]);
    Ok(())
}

/// What an investigation asks of an MCP server through the project's Runner is kept as that
/// investigation's: of a private incident's, only those who see the incident read it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_through_a_runner_is_kept_as_the_investigation_s_it_is_made_for() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    connect_behind_a_runner(&world.pool, world.project).await?;
    let incident = world.incident("Checkout is down", true).await?;
    let asks = [Step::Tool(LIST_MCP_TOOLS, json!({}))];
    let model = ScriptedModel::following(asks, "NO_CODE_FIX");
    let (run, kept_for) = tokio::join!(
        world.investigate(&incident, &model),
        run_of_the_next_call(&world.pool)
    );
    assert_eq!(kept_for?, Some(run?));
    Ok(())
}
