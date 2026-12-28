//! The AI agent of a host and the page that shows it, as they meet in production (#18220): the
//! agent registers with a project's ingestion key and reports what it knows of itself; the
//! server, as `ou_app::compose` builds it, says on the resource's page whether the agent reaches
//! it, and Test connection runs the resource's commands through the agent.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::Router;
use ou_agent::config::{AgentRuntimeConfig, CollectorKind};
use ou_agent::framework::{Collector, CollectorContext};
use ou_agent::health::HealthState;
use ou_agent::otlp::{OtlpExporter, OtlpExporterConfig};
use ou_agent::resource_ai::HostAiCollector;
use ou_ai::auto_remediation::agent_job::{AgentJob, Ran};
use ou_app::AppServer;
use ou_config::EnvSource;
use serde_json::{json, Value};
use sqlx::PgPool;
use tempfile::TempDir;
use uuid::Uuid;

use crate::ai_agents::{choose_fixes, how_to_turn_fixes_on};
use crate::data_observability_agent::{ingestion_key, serve, CLUSTER_KEY, ENCRYPTION_SECRET};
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
    pool: PgPool,
    /// The project's ingestion key.
    key: String,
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
            pool,
            key,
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

/// The agent of [`report`] was told nothing: its defaults hold where nobody chose on the page, and
/// what somebody chose there is theirs to change there (#18563).
#[test]
fn a_hosts_page_keeps_the_choice_that_its_agent_was_not_told() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        let page = "/api/resource-ai-access/status";
        let status = world.ask(page).await?;
        assert_eq!(status["aiSettingsSource"], "agent_defaults", "{status}");
        assert!(
            how_to_turn_fixes_on(&status).contains("ONEUPTIME_AI_FIXES"),
            "{status}"
        );

        // Somebody had chosen before the agent came.
        sqlx::query(r#"UPDATE "Host" SET "aiAccessConfiguredAt" = now() WHERE "_id" = $1"#)
            .bind(world.host)
            .execute(&world.pool)
            .await?;
        let project = world.project.to_string();
        let owner = [
            ("cookie", world.cookie.as_str()),
            ("tenantid", project.as_str()),
        ];
        let host = format!("/api/host/{}", world.host);
        for mode in ["Automatic", "Disabled"] {
            let chosen = choose_fixes(&world.server.router, &host, mode, &owner).await?;
            assert_eq!(chosen.status, StatusCode::OK, "{}", chosen.body);
            world.beat(json!({})).await?;
            let status = world.ask(page).await?;
            assert_eq!(status["aiSettingsSource"], "oneuptime", "{status}");
            assert_eq!(status["aiRemediationMode"], mode, "{status}");
        }
        let status = world.ask(page).await?;
        assert!(
            how_to_turn_fixes_on(&status).starts_with("Set \"Fixes\" to"),
            "{status}"
        );
        Ok(())
    })
}

/// The Host AI agent of these settings at work against the server at `base`, until it is
/// dropped.
fn start_agent(base: &str, key: &str) -> TestResult<tokio::sync::watch::Sender<bool>> {
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_URL", base),
        ("ONEUPTIME_INGESTION_KEY", key),
        ("HOST_NAME", HOST),
    ]);
    let context = CollectorContext {
        config: Arc::new(AgentRuntimeConfig::from_env(
            vec![CollectorKind::HostAi],
            &env,
        )?),
        env: Arc::new(env),
        otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(base, key))?),
        health: Arc::new(HealthState::new(VERSION)),
        http: reqwest::Client::new(),
    };
    let (stop, stopped) = tokio::sync::watch::channel(false);
    tokio::spawn(async move { HostAiCollector::new().run(context, stopped).await });
    Ok(stop)
}

/// A command the agent refuses, from the job it is handed to what OneUptime AI reads of it: the
/// command never started, so there is nothing to look after or to undo by hand.
#[test]
fn a_command_the_agent_refuses_is_read_as_one_that_never_started() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        // The agent itself takes the place of the one this world registered.
        let path = "/resource-ai-agent-ingest/disconnect";
        let answer = post_json(&world.server.router, path, &world.agent, &[]).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        let (base, _) = serve(world.server.router.clone()).await?;
        let _agent = start_agent(&base, &world.key)?;

        // A change, for an agent that only reads.
        let job: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "RunnerJob" (version, "projectId", "stepId", status, "stepType", origin,
                   script, payload, "timeoutInMs", "claimDeadlineAt", "targetResourceAiAgentId")
               SELECT 1, agent."projectId", 'ai-command-1', 'Pending', 'ResourceCommand',
                   'AiRemediation', 'systemctl restart nginx', $2, 20000,
                   now() + interval '5 minutes', agent."_id"
               FROM "ResourceAiAgent" agent WHERE agent."projectId" = $1
               RETURNING "_id""#,
        )
        .bind(world.project)
        .bind(json!({
            "resourceType": "Host",
            "resourceIdentifier": HOST,
            "resourceId": world.host,
            "program": "systemctl",
            "args": ["restart", "nginx"],
            "command": "systemctl restart nginx",
            "tier": "SafeWrite",
        }))
        .fetch_one(&world.pool)
        .await?;
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let job = loop {
            let job = AgentJob::read(&world.pool, job).await?.ok_or("no job")?;
            if job.has_ended() || std::time::Instant::now() > deadline {
                break job;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert_eq!(job.status, "Failed", "{job:?}");
        let why = job.error_message.as_deref().unwrap_or_default();
        assert!(
            why.starts_with("Refused by the Host AI agent: \"systemctl restart nginx\" changes the host, and this agent is read-only"),
            "{job:?}"
        );
        assert_eq!(job.output.as_deref().unwrap_or_default(), "");
        assert_eq!(job.exit_code, None);
        assert_eq!(job.ran(), Ran::Never);
        Ok(())
    })
}
