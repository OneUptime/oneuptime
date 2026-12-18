//! Live PostgreSQL proof of what a command OneUptime AI ran is stored as (Node's
//! `RunnerJobService.submitResult`): whatever the agent that ran it sent, an AI job's output and
//! error message are stored with their credentials masked - by the rules of the program a resource
//! AI agent ran, then the generic rules, then the redaction a model is shown text with - while a
//! runbook step's output is stored as the operator's script printed it.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt as _;
use ou_runbook::{
    build_router, PgRunbookStore, RegisteredRunner, RunbookExecutionEngine, RunbookServerState,
    RunbookStepType, RunnerCapabilitySet, RunnerConnectionStatus, RunnerJob, RunnerJobOrigin,
    RunnerJobStatus,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const RUNNER_KEY: &str = "ai-output-runner-key-0123456789";

/// What `docker inspect` prints of a database's container: its whole Env list is credentials to
/// the Docker rules, and its label holds an address only a model's redaction hides.
const DOCKER_INSPECT: &str = r#"[{"Id":"4f1c","Config":{"Env":["POSTGRES_PASSWORD=hunter2","APP_MODE=prod"],"Image":"postgres:16","Labels":{"maintainer":"ann@example.com"}}}]"#;
const DOCKER_INSPECT_STORED: &str = r#"[{"Id":"4f1c","Config":{"Env":["POSTGRES_PASSWORD=[redacted]","APP_MODE=[redacted]"],"Image":"postgres:16","Labels":{"maintainer":"[model-redacted]"}}}]"#;

/// What a failed login says of the password it was given.
const LOGIN_FAILED: &str = "Exit code 1: login to registry.example.com failed: --password hunter2";
const LOGIN_FAILED_STORED: &str =
    "Exit code 1: login to registry.example.com failed: --password [redacted]";

/// What `pg_stat_activity` prints of a statement that sets a password.
const DATABASE_QUERY: &str =
    "pid | query\n42 | UPDATE users SET password = 'hunter2' WHERE email = 'ann@example.com'";
const DATABASE_QUERY_STORED: &str =
    "pid | query\n42 | UPDATE users SET password = '[redacted]' WHERE email = '?'";

/// What `kubectl get secret -o yaml` prints.
const SECRET_YAML: &str = "apiVersion: v1\ndata:\n  password: aHVudGVyMg==\nkind: Secret\nmetadata:\n  name: db\n  annotations:\n    owner: ann@example.com\n";
const SECRET_YAML_STORED: &str = "apiVersion: v1\ndata:\n  password: [redacted]\nkind: Secret\nmetadata:\n  name: db\n  annotations:\n    owner: [model-redacted]\n";

/// Stands in for the AI crate's `ToolResultSerializer::redact`, which the server installs.
fn for_models(text: &str) -> String {
    text.replace("ann@example.com", "[model-redacted]")
}

async fn pg_pool(
) -> Result<Option<(ou_testkit::TestPgDatabase, PgPool)>, Box<dyn std::error::Error>> {
    let required = std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() == Some("1");
    match ou_db_pg::testing::fresh_pool().await {
        Ok(Some(pair)) => Ok(Some(pair)),
        Ok(None) if !required => Ok(None),
        Ok(None) => Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into()),
        Err(error) if !required => {
            eprintln!("skipping live PG test: {error}");
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

async fn send(
    router: &Router,
    uri: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = router
        .clone()
        .oneshot(request.body(Body::from(serde_json::to_vec(&body)?))?)
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

fn text(body: &Value, field: &str) -> Result<String, String> {
    body[field]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| format!("no {field} in {body}"))
}

/// An agent registered at `ingress` with the project's ingestion key: its id and key.
async fn register(
    router: &Router,
    ingress: &str,
    token: &str,
    registration: Value,
) -> Result<(Uuid, String), Box<dyn std::error::Error>> {
    let (status, registered) = send(
        router,
        &format!("/{ingress}/register"),
        &[("x-oneuptime-token", token)],
        registration,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{registered}");
    Ok((
        Uuid::parse_str(&text(&registered, "agentId")?)?,
        text(&registered, "agentKey")?,
    ))
}

/// Who runs a job, and how it is queued for them.
enum Holder {
    Runner(Uuid),
    KubernetesAiAgent(Uuid),
    ResourceAiAgent(Uuid),
}

/// A job `holder` holds (claimed, its lease running), as a claim leaves it.
async fn held_job(
    store: &PgRunbookStore,
    project_id: Uuid,
    holder: &Holder,
    origin: RunnerJobOrigin,
    step_type: RunbookStepType,
    payload: Value,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let job_id = Uuid::new_v4();
    let now = Utc::now();
    let (runner_id, kubernetes_ai_agent_id, resource_ai_agent_id, holder_id) = match holder {
        Holder::Runner(id) => (Some(*id), None, None, *id),
        Holder::KubernetesAiAgent(id) => (None, Some(*id), None, *id),
        Holder::ResourceAiAgent(id) => (None, None, Some(*id), *id),
    };
    let job = RunnerJob {
        job_id,
        project_id,
        runbook_execution_id: None,
        runner_id,
        kubernetes_ai_agent_id,
        resource_ai_agent_id,
        cluster_identifier: kubernetes_ai_agent_id.map(|_| "production".to_string()),
        resource_identifier: resource_ai_agent_id.map(|_| "docker-host-1".to_string()),
        origin,
        step_id: format!("ai-output-{}", job_id.simple()),
        step_type,
        status: RunnerJobStatus::Running,
        script: String::new(),
        payload,
        secret_variable_names: Vec::new(),
        external_mcp_server_id: None,
        inputs: json!({}),
        trigger: None,
        timeout_in_ms: 30_000,
        created_at: now,
        claimed_at: Some(now),
        lease_expires_at: Some(now + ChronoDuration::minutes(10)),
        resolved_secret_values: Vec::new(),
        result: None,
    };
    store
        .upsert_job(
            &job,
            Some(holder_id),
            Some(now + ChronoDuration::minutes(10)),
        )
        .await?;
    Ok(job_id)
}

/// Sends a failed result for `job_id` from `ingress` with `output` and `error_message`.
async fn submit(
    router: &Router,
    ingress: &str,
    job_id: Uuid,
    credentials: (&str, &str),
    output: &str,
    error_message: &str,
) -> TestResult {
    let (status, body) = send(
        router,
        &format!("/{ingress}/job/{job_id}/result"),
        &[],
        json!({
            "agentId": credentials.0,
            "agentKey": credentials.1,
            "success": false,
            "output": output,
            "exitCode": 1,
            "errorMessage": error_message,
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["accepted"], true, "{body}");
    Ok(())
}

/// The output and error message a job's row holds.
async fn stored(
    pool: &PgPool,
    job_id: Uuid,
) -> Result<(Option<String>, Option<String>), Box<dyn std::error::Error>> {
    Ok(
        sqlx::query_as(r#"SELECT "output", "errorMessage" FROM "RunnerJob" WHERE "_id" = $1"#)
            .bind(job_id)
            .fetch_one(pool)
            .await?,
    )
}

#[tokio::test]
async fn an_ai_commands_output_is_stored_with_its_credentials_masked_whatever_its_agent_sent(
) -> TestResult {
    let Some((_db, pool)) = pg_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi") VALUES ($1, 1, 'AI output', $2, true)"#,
    )
    .bind(project_id)
    .bind(format!("ai-output-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let store = Arc::new(PgRunbookStore::new(pool.clone()));
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let state = RunbookServerState::new(Arc::new(engine)).with_pg_store(Arc::clone(&store));
    let token = format!("ingest-{}", Uuid::new_v4().simple());
    state.add_telemetry_ingest_key(token.as_str(), project_id);
    state.set_ai_job_text_redactor(for_models);
    assert!(state.redacts_ai_job_text_for_models());
    let router = build_router(Arc::new(state));

    // A Docker AI agent's command: the Docker rules mask the whole Env list (APP_MODE too, which
    // no generic rule would), the generic rules the password flag, the model's the address.
    let (docker_agent, docker_key) = register(
        &router,
        "resource-ai-agent-ingest",
        &token,
        json!({ "resourceType": "DockerHost", "resourceIdentifier": "docker-host-1" }),
    )
    .await?;
    let docker_job = held_job(
        &store,
        project_id,
        &Holder::ResourceAiAgent(docker_agent),
        RunnerJobOrigin::AiInvestigation,
        RunbookStepType::ResourceCommand,
        json!({ "program": "docker", "args": ["inspect", "db"], "resourceType": "DockerHost" }),
    )
    .await?;
    let docker_credentials = (docker_agent.to_string(), docker_key);
    submit(
        &router,
        "resource-ai-agent-ingest",
        docker_job,
        (&docker_credentials.0, &docker_credentials.1),
        DOCKER_INSPECT,
        LOGIN_FAILED,
    )
    .await?;
    assert_eq!(
        stored(&pool, docker_job).await?,
        (
            Some(DOCKER_INSPECT_STORED.to_string()),
            Some(LOGIN_FAILED_STORED.to_string())
        )
    );

    // A Database AI agent's command: a statement's literals are read with the db program's rules.
    let (database_agent, database_key) = register(
        &router,
        "resource-ai-agent-ingest",
        &token,
        json!({ "resourceType": "DatabaseServer", "resourceIdentifier": "postgres://db-1:5432/app" }),
    )
    .await?;
    let database_job = held_job(
        &store,
        project_id,
        &Holder::ResourceAiAgent(database_agent),
        RunnerJobOrigin::AiRemediation,
        RunbookStepType::ResourceCommand,
        json!({ "program": " db ", "args": ["sessions"], "resourceType": "DatabaseServer" }),
    )
    .await?;
    let database_credentials = (database_agent.to_string(), database_key);
    submit(
        &router,
        "resource-ai-agent-ingest",
        database_job,
        (&database_credentials.0, &database_credentials.1),
        DATABASE_QUERY,
        LOGIN_FAILED,
    )
    .await?;
    assert_eq!(
        stored(&pool, database_job).await?,
        (
            Some(DATABASE_QUERY_STORED.to_string()),
            Some(LOGIN_FAILED_STORED.to_string())
        )
    );

    // A Kubernetes AI agent's `kubectl get secret -o yaml`: the Secret's data values masked.
    let (cluster_agent, cluster_key) = register(
        &router,
        "kubernetes-ai-agent-ingest",
        &token,
        json!({ "clusterName": "production" }),
    )
    .await?;
    let cluster_job = held_job(
        &store,
        project_id,
        &Holder::KubernetesAiAgent(cluster_agent),
        RunnerJobOrigin::AiInvestigation,
        RunbookStepType::Kubectl,
        json!({ "argv": ["get", "secret", "db", "-o", "yaml"] }),
    )
    .await?;
    let cluster_credentials = (cluster_agent.to_string(), cluster_key);
    submit(
        &router,
        "kubernetes-ai-agent-ingest",
        cluster_job,
        (&cluster_credentials.0, &cluster_credentials.1),
        SECRET_YAML,
        LOGIN_FAILED,
    )
    .await?;
    assert_eq!(
        stored(&pool, cluster_job).await?,
        (
            Some(SECRET_YAML_STORED.to_string()),
            Some(LOGIN_FAILED_STORED.to_string())
        )
    );

    // A Runner that runs AI commands: its AI job is masked the same way; a runbook step it runs
    // is the operator's own script, stored as it printed.
    let runner = Uuid::new_v4();
    store
        .upsert_runner(&RegisteredRunner {
            id: runner,
            project_id: Some(project_id),
            key: RUNNER_KEY.to_string(),
            is_global_runner: false,
            is_kubernetes_agent: false,
            cluster_identifier: None,
            capabilities: RunnerCapabilitySet {
                can_run_runbooks: true,
                can_run_code_fix_tasks: false,
                can_run_ai_commands: true,
            },
            version: Some("18.8.0".to_string()),
            host_info: json!({}),
            takes_code_fixes: false,
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: Some(Utc::now()),
            diagnostic_log_lines: Vec::new(),
        })
        .await?;
    let runner_credentials = (runner.to_string(), RUNNER_KEY.to_string());
    let ai_on_runner = held_job(
        &store,
        project_id,
        &Holder::Runner(runner),
        RunnerJobOrigin::AiRemediation,
        RunbookStepType::Kubectl,
        json!({ "argv": ["get", "secret", "db", "-o", "yaml"] }),
    )
    .await?;
    submit(
        &router,
        "runner-ingest",
        ai_on_runner,
        (&runner_credentials.0, &runner_credentials.1),
        SECRET_YAML,
        LOGIN_FAILED,
    )
    .await?;
    assert_eq!(
        stored(&pool, ai_on_runner).await?,
        (
            Some(SECRET_YAML_STORED.to_string()),
            Some(LOGIN_FAILED_STORED.to_string())
        )
    );

    let runbook_step = held_job(
        &store,
        project_id,
        &Holder::Runner(runner),
        RunnerJobOrigin::Runbook,
        RunbookStepType::Bash,
        json!({}),
    )
    .await?;
    submit(
        &router,
        "runner-ingest",
        runbook_step,
        (&runner_credentials.0, &runner_credentials.1),
        SECRET_YAML,
        LOGIN_FAILED,
    )
    .await?;
    assert_eq!(
        stored(&pool, runbook_step).await?,
        (
            Some(SECRET_YAML.to_string()),
            Some(LOGIN_FAILED.to_string())
        )
    );
    Ok(())
}
