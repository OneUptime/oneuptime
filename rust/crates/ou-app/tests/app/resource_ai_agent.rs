//! The AI agent of a host and the page that shows it, as they meet in production (#18220): the
//! agent registers with a project's ingestion key and reports what it knows of itself; the
//! server, as `ou_app::compose` builds it, says on the resource's page whether the agent reaches
//! it, and Test connection runs the resource's commands through the agent.

use std::time::Duration;

use axum::http::StatusCode;
use axum::Router;
use ou_app::AppServer;
use serde_json::{json, Value};
use tempfile::TempDir;
use uuid::Uuid;

use crate::data_observability_agent::{ingestion_key, CLUSTER_KEY, ENCRYPTION_SECRET};
use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, signed_in_owner, Services,
    TestResult,
};

const HOST: &str = "web-01";
const VERSION: &str = "18.8.0";

/// A server, an owner who is signed in, and a host of theirs whose AI agent has registered.
struct World {
    server: AppServer,
    project: Uuid,
    cookie: String,
    host: Uuid,
    /// What the agent holds since it registered: its id and its key.
    agent: Value,
    // Go after everything that uses them.
    _files: TempDir,
    _services: Services,
}

/// What a Host AI agent of 18.8.0 reports of itself: nothing of whether it reaches the host.
fn report() -> Value {
    json!({
        "resourceType": "Host",
        "resourceIdentifier": HOST,
        "agentVersion": VERSION,
        "allowWrites": false,
        "allowWritesSetting": null,
        "writeTargets": [],
        "protectedTargets": ["oneuptime-host-ai-agent"],
        "aiSettings": { "investigation": true, "fixes": "Disabled", "isConfigured": false },
        "reportedAt": "2026-12-25T04:00:00.000Z",
    })
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[
            ("ONEUPTIME_SECRET", CLUSTER_KEY),
            ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
        ]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let project = Uuid::new_v4();
        let cookie = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        let host = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
               VALUES ($1, 1, $2, $3, $4, $3)"#,
        )
        .bind(host)
        .bind(project)
        .bind(HOST)
        .bind(format!("host-{}", host.simple()))
        .execute(&pool)
        .await?;

        let key = ingestion_key(&pool, project).await?;
        let registered = post_json(
            &server.router,
            "/resource-ai-agent-ingest/register",
            &json!({
                "agentId": format!("ou-resource-ai-{HOST}"),
                "agentVersion": VERSION,
                "resourceType": "Host",
                "resourceIdentifier": HOST,
                "resourceName": HOST,
                "allowWrites": false,
                "writeTargets": [],
                "protectedTargets": ["oneuptime-host-ai-agent"],
                "posture": report(),
            }),
            &[("x-oneuptime-token", key.as_str())],
        )
        .await?;
        assert_eq!(registered.status, StatusCode::OK, "{}", registered.body);
        let registered = registered.json()?;
        assert_eq!(registered["resourceId"], json!(host), "{registered}");
        Ok(Some(Self {
            server,
            project,
            cookie,
            host,
            agent: json!({
                "agentId": registered["agentId"],
                "agentKey": registered["agentKey"],
            }),
            _files: files,
            _services: services,
        }))
    }

    /// What the owner is answered on the page of the host's AI agent.
    async fn ask(&self, path: &str) -> TestResult<Value> {
        let project = self.project.to_string();
        let owner = [
            ("cookie", self.cookie.as_str()),
            ("tenantid", project.as_str()),
        ];
        let body = json!({ "resourceType": "Host", "resourceId": self.host });
        let answer = post_json(&self.server.router, path, &body, &owner).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        answer.json()
    }

    /// The agent's next heartbeat, with `reach` in its report.
    async fn beat(&self, reach: Value) -> TestResult {
        let mut posture = report();
        merge(&mut posture, reach);
        let mut body = json!({ "agentVersion": VERSION, "posture": posture });
        merge(&mut body, self.agent.clone());
        let path = "/resource-ai-agent-ingest/heartbeat";
        let answer = post_json(&self.server.router, path, &body, &[]).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        Ok(())
    }
}

/// Puts the fields of `more` into `into`.
fn merge(into: &mut Value, more: Value) {
    if let (Some(into), Value::Object(more)) = (into.as_object_mut(), more) {
        into.extend(more);
    }
}

/// The step that helps where the page says the agent cannot reach its resource, or none.
fn cannot_reach(status: &Value) -> Option<&str> {
    status["gaps"]
        .as_array()?
        .iter()
        .find(|gap| gap["code"] == "ai_agent_unreachable_resource")?["nextStep"]
        .as_str()
}

/// Answers each command the server hands the agent with the command's own words.
async fn work(router: Router, agent: Value) -> TestResult {
    loop {
        let mut body = json!({ "waitSeconds": 0 });
        merge(&mut body, agent.clone());
        let path = "/resource-ai-agent-ingest/claim-next-job";
        let claimed = post_json(&router, path, &body, &[]).await?.json()?;
        let job = &claimed["job"];
        let Some(id) = job["jobId"].as_str() else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let payload = &job["payload"];
        let words: Vec<&str> = std::iter::once(&payload["program"])
            .chain(payload["args"].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .collect();
        let mut result = json!({ "success": true, "exitCode": 0, "output": words.join(" ") });
        merge(&mut result, agent.clone());
        let path = format!("/resource-ai-agent-ingest/job/{id}/result");
        post_json(&router, &path, &result, &[]).await?;
    }
}

#[test]
fn an_agent_is_shown_as_unable_to_reach_its_host_only_when_it_says_so() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        let status = world.ask("/api/resource-ai-access/status").await?;
        assert_eq!(cannot_reach(&status), None, "{status}");
        let agent = &status["agent"];
        assert_eq!(agent["isOnline"], true, "{status}");
        // The page says "cannot reach" where the report does.
        assert_ne!(agent["posture"]["reachable"], false, "{status}");

        let working = tokio::spawn(work(world.server.router.clone(), world.agent.clone()));
        let tested = world.ask("/api/resource-ai-access/test").await?;
        working.abort();
        assert_eq!(tested["ok"], true, "{tested}");
        assert_eq!(
            tested["message"],
            "OneUptime AI can run commands on \"web-01\" through the Host AI agent."
        );
        let ran: Vec<&str> = tested["results"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|result| result["output"].as_str())
            .collect();
        assert_eq!(
            ran,
            ["uptime", "systemctl list-units --failed --no-pager"],
            "{tested}"
        );

        let why = "nsenter: cannot open /proc/1/ns/ipc: Permission denied";
        world
            .beat(json!({ "reachable": false, "reachError": why }))
            .await?;
        let status = world.ask("/api/resource-ai-access/status").await?;
        assert!(
            cannot_reach(&status).is_some_and(|step| step.contains(why)),
            "{status}"
        );
        assert_eq!(status["agent"]["posture"]["reachable"], false, "{status}");

        world.beat(json!({ "reachable": true })).await?;
        let status = world.ask("/api/resource-ai-access/status").await?;
        assert_eq!(cannot_reach(&status), None, "{status}");
        assert_eq!(status["agent"]["posture"]["reachable"], true, "{status}");
        Ok(())
    })
}
