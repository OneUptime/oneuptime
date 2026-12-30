//! Ask AI reads a connected cloud account live, without a Cloud AI agent (#18326): from the page
//! of one of its resources, and from the page of an incident that is linked to one.

use super::*;
use crate::live_clouds::{LiveClouds, CLOUDS, LIVE_STATE};

impl Fixture {
    /// An incident that is linked to a cloud resource.
    async fn incident_on(&self, resource: Uuid) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"WITH state AS (
                   INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order")
                   VALUES (1, $1, 'Identified', 'identified', '#ef4444', 1) RETURNING "_id"),
               severity AS (
                   INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
                   VALUES (1, $1, 'Critical', 'critical', '#ef4444', 1) RETURNING "_id"),
               incident AS (
                   INSERT INTO "Incident" (version, "projectId", title, slug,
                          "currentIncidentStateId", "incidentSeverityId")
                   SELECT 1, $1, 'Payments are down', 'payments', state."_id", severity."_id"
                     FROM state, severity RETURNING "_id")
               INSERT INTO "IncidentCloudResource" ("incidentId", "cloudResourceId")
               SELECT "_id", $2 FROM incident RETURNING "incidentId""#,
        )
        .bind(self.project)
        .bind(resource)
        .fetch_one(&self.pool)
        .await?)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cloud_resource_is_read_live_from_its_page_and_from_an_incident() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let clouds = LiveClouds::installed();
    let f = fixture_with(pool, ScriptedProjectLlm::new(Vec::new()), None, true).await?;
    seed_provider(&f.pool, Some(f.project), false).await?;
    let [aws, ..] = CLOUDS;
    let connected = aws.connect(&f.pool, f.project).await?;
    let account = connected.account;
    let command = format!("cloud describe {}", aws.resource);
    let read: &'static str = Box::leak(
        json!({
            "resourceId": account.to_string(),
            "command": command,
            "rationale": "Its state now.",
        })
        .to_string()
        .into_boxed_str(),
    );
    let resource_page = json!({
        "type": "Resource",
        "resourceType": "CloudResource",
        "entityId": connected.resource.to_string(),
        "entityTitle": "payments",
    });
    let incident_page = json!({
        "type": "Incident",
        "entityId": f.incident_on(connected.resource).await?.to_string(),
        "entityTitle": "Payments are down",
    });
    // Without an agent, and with one that is offline.
    for agent in [None, Some((false, true))] {
        if let Some(agent) = agent {
            aws.set_agent(&f.pool, f.project, account, agent).await?;
        }
        for (page, names_the_resource) in [(&resource_page, true), (&incident_page, false)] {
            let read_before = clouds.commands_on(account).len();
            f.llm.script.lock().extend([
                Reply::Call("run_infrastructure_command", read),
                Reply::Answer("Its status is degraded [C1]."),
            ]);
            let asked = f
                .ask(json!({ "content": "Is payments up?", "pageContext": page }))
                .await?;
            assert_eq!(f.finished(asked.run).await?, "Completed");
            let calls: Vec<AiLogRequest> = f
                .llm
                .calls_of(OBSERVABILITY_CHAT_FEATURE)
                .into_iter()
                .filter(|call| call.ai_run_id == Some(asked.run))
                .collect();
            let [first, second] = calls.as_slice() else {
                return Err(format!("{} calls of the model", calls.len()).into());
            };

            // It is told that it reads the account itself, and by which id its resource.
            let told = &first.messages[0].content;
            let access = format!("- AWS account \"prod\" (resourceId: {account}): LIVE READ access via run_infrastructure_command, through its read-only cloud connection and without an agent (programs: cloud).");
            assert!(told.contains(&access), "{told}");
            assert!(!told.contains("What would let you run commands"), "{told}");
            let note = format!("This page is about the cloud resource \"payments\", {} in its account's inventory.", aws.resource);
            assert_eq!(told.contains(&note), names_the_resource, "{told}");
            let tools: Vec<&str> = first
                .tools
                .iter()
                .flatten()
                .filter(|tool| tool.name == "run_infrastructure_command")
                .map(|tool| tool.description.as_str())
                .collect();
            let [tool] = tools.as_slice() else {
                return Err(format!("offered {} times", tools.len()).into());
            };
            let target =
                format!("- AWS account \"prod\" — resourceId: {account} — programs: cloud");
            assert!(tool.contains(&target), "{tool}");

            // One read, which this server made, and the answer cites it.
            let read = clouds.commands_on(account);
            assert_eq!(read.len(), read_before + 1);
            assert_eq!(read.last(), Some(&command));
            let answered: String = second
                .messages
                .iter()
                .filter(|message| message.role == MessageRole::Tool)
                .map(|message| message.content.as_str())
                .collect();
            assert!(answered.contains(LIVE_STATE), "{answered}");
            let (_, _, citations) = f.answer_of(asked.assistant_message).await?;
            assert_eq!(citations.as_array().map(Vec::len), Some(1), "{citations}");
        }
    }
    let queued: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "RunnerJob""#)
        .fetch_one(&f.pool)
        .await?;
    assert_eq!(queued, 0);
    Ok(())
}
