//! An investigation reads the cloud accounts that its incident or alert is linked to live, through
//! their read-only connection (#18326): on AWS, Azure and Google Cloud, whatever their Cloud AI
//! agent, which is for fixes.

use ou_ai::MessageRole;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use serde_json::json;
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use super::{ScriptedModel, Step, TestResult, World};
use crate::live_clouds::{LiveClouds, CLOUDS, LIVE_STATE};

const COMMAND_TOOL: &str = "run_infrastructure_command";

impl World {
    /// Links `record` to a cloud resource.
    async fn link(&self, record: &WorkspaceRecord, resource: Uuid) -> TestResult {
        let (table, subject) = match record.event_type {
            WorkspaceEventType::Alert => ("AlertCloudResource", "alertId"),
            _ => ("IncidentCloudResource", "incidentId"),
        };
        sqlx::query(AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("{subject}", "cloudResourceId") VALUES ($1::uuid, $2)"#
        )))
        .bind(&record.id)
        .bind(resource)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Adds an LLM provider, without which the project's infrastructure is not looked at.
    async fn add_llm_provider(&self) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "LlmProvider" (version, "projectId", name, slug, "llmType", "isGlobalLlm")
               VALUES (1, $1, 'OpenAI', 'openai', 'OpenAI', FALSE)"#,
        )
        .bind(self.project)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// What a run was told before it was asked anything, and what it was asked.
fn told(model: &ScriptedModel) -> String {
    let asked = model.asked.lock();
    let first = asked.first().into_iter().flatten();
    first.map(|message| message.content.as_str()).collect()
}

/// What its tools answered it.
fn answered(model: &ScriptedModel) -> String {
    let asked = model.asked.lock();
    let last = asked.last().into_iter().flatten();
    last.filter(|message| message.role == MessageRole::Tool)
        .map(|message| message.content.as_str())
        .collect()
}

/// What it was told of `tool`, once for each time it was offered it.
fn told_of(model: &ScriptedModel, tool: &str) -> Vec<String> {
    let offered = model.offered.lock();
    let named = offered.iter().filter(|offer| offer.name == tool);
    named.map(|offer| offer.description.clone()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connected_cloud_account_is_read_live_whatever_its_agent() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let clouds = LiveClouds::installed();
    world.add_llm_provider().await?;
    for cloud in CLOUDS {
        let connected = cloud.connect(&world.pool, world.project).await?;
        let account = connected.account;
        let records = [
            world.incident("Payments are down", false).await?,
            world.alert("Payments are slow").await?,
        ];
        for record in &records {
            world.link(record, connected.resource).await?;
        }
        let command = format!("cloud describe {}", cloud.resource);
        // None, one that is offline, and one that cannot reach the account.
        for agent in [None, Some((false, true)), Some((true, false))] {
            if let Some(agent) = agent {
                cloud
                    .set_agent(&world.pool, world.project, account, agent)
                    .await?;
            }
            for record in &records {
                let of = format!("{} {agent:?} {:?}", cloud.name, record.event_type);
                let read_before = clouds.commands_on(account).len();
                let read = Step::Tool(
                    COMMAND_TOOL,
                    json!({
                        "resourceId": account.to_string(),
                        "command": command,
                        "rationale": "Its state now.",
                    }),
                );
                let model = ScriptedModel::following([read], "NO_CODE_FIX");
                let run = world.investigate(record, &model).await?;

                // It is told that it reads the account itself, how, and of no agent it lacks.
                let told = told(&model);
                for said in [
                    format!("- {} \"prod\" (resourceId: {account}): LIVE READ access via {COMMAND_TOOL}, through its read-only cloud connection and without an agent (programs: cloud).", cloud.name),
                    format!("OneUptime AI can read live: {} \"prod\".", cloud.name),
                ] {
                    assert!(told.contains(&said), "{of}: no {said:?} in {told}");
                }
                for lacking in [
                    "CANNOT inspect directly",
                    "NO direct access",
                    "agent is not connected",
                    "agent is offline",
                    "Install the",
                    "install the",
                ] {
                    assert!(!told.contains(lacking), "{of}: {lacking:?} in {told}");
                }
                let tool = told_of(&model, COMMAND_TOOL);
                let [tool] = tool.as_slice() else {
                    return Err(format!("{of}: offered {} times", tool.len()).into());
                };
                for said in [
                    format!(
                        "- {} \"prod\" — resourceId: {account} — programs: cloud",
                        cloud.name
                    ),
                    "query_cloud_resource finds it".to_string(),
                ] {
                    assert!(tool.contains(&said), "{of}: no {said:?} in {tool}");
                }
                assert_eq!(told_of(&model, "query_cloud_resource").len(), 1, "{of}");

                // One read, which this server made.
                let read = clouds.commands_on(account);
                assert_eq!(read.len(), read_before + 1, "{of}");
                assert_eq!(read.last(), Some(&command), "{of}");
                let answered = answered(&model);
                for said in [
                    LIVE_STATE,
                    "<tool_result source=\"untrusted_cloud_output\">",
                ] {
                    assert!(answered.contains(said), "{of}: no {said:?} in {answered}");
                }
                let analyses = world.analyses_of(record).await?;
                assert!(analyses.iter().any(|(_, by)| *by == Some(run)), "{of}");
            }
        }
    }
    // Nothing waits for an agent.
    let queued: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "RunnerJob""#)
        .fetch_one(&world.pool)
        .await?;
    assert_eq!(queued, 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_that_no_connection_reads_is_said_to_need_one() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.add_llm_provider().await?;
    for cloud in CLOUDS {
        let connected = cloud.connect(&world.pool, world.project).await?;
        let incident = world.incident("Payments are down", false).await?;
        world.link(&incident, connected.resource).await?;
        // Its agent, which is there, reads nothing for an investigation.
        cloud
            .set_agent(&world.pool, world.project, connected.account, (true, true))
            .await?;
        sqlx::query(r#"UPDATE "CloudAccount" SET "cloudConnectionId" = NULL WHERE "_id" = $1"#)
            .bind(connected.account)
            .execute(&world.pool)
            .await?;

        let model = ScriptedModel::that_reads("NO_CODE_FIX");
        world.investigate(&incident, &model).await?;
        let told = told(&model);
        for said in [
            format!("NO direct access — No cloud connection reads this {}.", cloud.name),
            format!("{} \"prod\" (no cloud connection reads this {} — the operator should connect it under Cloud → Connect", cloud.name, cloud.name),
        ] {
            assert!(told.contains(&said), "no {said:?} in {told}");
        }
        for wrong in ["LIVE READ access", "Install the", "install the"] {
            assert!(!told.contains(wrong), "{wrong:?} in {told}");
        }
        assert!(told_of(&model, COMMAND_TOOL).is_empty(), "{}", cloud.name);
    }
    Ok(())
}
