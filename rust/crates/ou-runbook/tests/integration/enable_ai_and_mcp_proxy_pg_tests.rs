//! Live PostgreSQL tests of what a Runner is handed for OneUptime AI's commands: Enable AI read
//! from the project's row as a command leaves OneUptime and while its agent holds it (Node's
//! `AiCommandKillSwitch`), and the decrypted sign-in an `McpProxy` job carries (Node's
//! `prepareMcpProxyClaim`).

use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    Router,
};
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt as _;
use ou_cache::LocalCacheBackend;
use ou_crypto::{decrypt_strict, encrypt};
use ou_db_pg::metadata::find_table;
use ou_db_pg::props::InteractionProps;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_runbook::{
    DefaultWorkerStepExecutor, PgRunbookServerState, PgRunbookStore, RegisteredRunner, Runbook,
    RunbookExecutionEngine, RunbookJobExecutor, RunbookStep, RunbookStepType, RunbookTriggerType,
    RunbookVariableRecord, RunnerCapabilitySet, RunnerConnectionStatus, RunnerJob, RunnerJobOrigin,
    RunnerJobStatus, ServerSecurityConfig, StartRunbookRequest, StepRunnerResolution,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ENCRYPTION_SECRET: &str = "w5b-enable-ai-mcp-proxy-encryption-secret";
const RUNNER_KEY: &str = "w5b-project-runner-key-0123456789";
const CLAIM_REFUSAL: &str = "OneUptime AI was turned off for this project (Enable AI) before this command left OneUptime, so its agent did not run it.";
const STOP_REASON: &str =
    "OneUptime AI was turned off for this project (Enable AI) while its agent held this command.";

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
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))?,
        )
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

async fn seed_project(pool: &PgPool, enable_ai: bool) -> Result<Uuid, Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug", "enableAi")
           VALUES ($1, NOW(), NOW(), 1, 'Enable AI Project', $2, $3)"#,
    )
    .bind(project_id)
    .bind(format!("w5b-{}", project_id.simple()))
    .bind(enable_ai)
    .execute(pool)
    .await?;
    Ok(project_id)
}

async fn set_enable_ai(pool: &PgPool, project_id: Uuid, enable_ai: bool) -> TestResult {
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = $2 WHERE "_id" = $1"#)
        .bind(project_id)
        .bind(enable_ai)
        .execute(pool)
        .await?;
    Ok(())
}

async fn server_on(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<(Arc<PgRunbookStore>, Router, Uuid), Box<dyn std::error::Error>> {
    let store = Arc::new(
        PgRunbookStore::new(pool.clone()).with_encryption_secrets(ENCRYPTION_SECRET, None),
    );
    let server = PgRunbookServerState::with_store(
        Arc::clone(&store),
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        format!("w5b-runbook-{}:", Uuid::new_v4().simple()),
        Arc::new(LocalCacheBackend::new(64)),
    );
    let runner_id = Uuid::new_v4();
    store
        .upsert_runner(&RegisteredRunner {
            id: runner_id,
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
            takes_code_fixes: None,
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: Some(Utc::now()),
        })
        .await?;
    Ok((store, server.router(), runner_id))
}

fn runner_job(
    project_id: Uuid,
    runner_id: Uuid,
    origin: RunnerJobOrigin,
    step_type: RunbookStepType,
    payload: Value,
) -> RunnerJob {
    let job_id = Uuid::new_v4();
    RunnerJob {
        job_id,
        project_id,
        runbook_execution_id: None,
        runner_id: Some(runner_id),
        kubernetes_ai_agent_id: None,
        resource_ai_agent_id: None,
        cluster_identifier: None,
        resource_identifier: None,
        origin,
        step_id: format!("w5b-{}", job_id.simple()),
        step_type,
        status: RunnerJobStatus::Pending,
        script: "echo hello".to_string(),
        payload,
        inputs: json!({}),
        trigger: None,
        timeout_in_ms: 30_000,
        created_at: Utc::now(),
        claimed_at: None,
        lease_expires_at: None,
        resolved_secret_values: Vec::new(),
        result: None,
    }
}

/// What sent an AI command: an AI run, or a remediation suggestion (an access test has neither).
#[derive(Clone, Copy)]
enum JobLink {
    AiRun,
    RemediationSuggestion,
}

/// Queues `job`, sent by `link`.
async fn queue(
    store: &PgRunbookStore,
    pool: &PgPool,
    job: &RunnerJob,
    link: Option<JobLink>,
) -> TestResult {
    store
        .upsert_job(job, None, Some(Utc::now() + ChronoDuration::minutes(10)))
        .await?;
    let sql = match link {
        None => return Ok(()),
        Some(JobLink::AiRun) => r#"UPDATE "RunnerJob" SET "aiRunId" = $2 WHERE "_id" = $1"#,
        Some(JobLink::RemediationSuggestion) => {
            r#"UPDATE "RunnerJob" SET "autoRemediationSuggestionId" = $2 WHERE "_id" = $1"#
        }
    };
    sqlx::query(sql)
        .bind(job.job_id)
        .bind(Uuid::new_v4())
        .execute(pool)
        .await?;
    Ok(())
}

async fn claim(router: &Router, runner_id: Uuid) -> Result<Value, Box<dyn std::error::Error>> {
    let (status, body) = send(
        router,
        "/runner-ingest/claim-next-job",
        json!({
            "agentId": runner_id.to_string(),
            "agentKey": RUNNER_KEY,
            "features": ["mcp-proxy"],
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(body["job"].clone())
}

async fn job_heartbeat(
    router: &Router,
    runner_id: Uuid,
    job_id: Uuid,
) -> Result<Value, Box<dyn std::error::Error>> {
    let (status, body) = send(
        router,
        &format!("/runner-ingest/job/{job_id}/heartbeat"),
        json!({ "agentId": runner_id.to_string(), "agentKey": RUNNER_KEY }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(body)
}

async fn job_status(
    pool: &PgPool,
    job_id: Uuid,
) -> Result<(String, Option<String>), Box<dyn std::error::Error>> {
    let row: (String, Option<String>) =
        sqlx::query_as(r#"SELECT "status", "errorMessage" FROM "RunnerJob" WHERE "_id" = $1"#)
            .bind(job_id)
            .fetch_one(pool)
            .await?;
    Ok(row)
}

#[tokio::test]
async fn enable_ai_read_from_the_project_holds_ai_commands_at_claim_and_while_held() -> TestResult {
    let Some((_db, pool)) = pg_pool().await? else {
        return Ok(());
    };
    let project_id = seed_project(&pool, false).await?;
    let (store, router, runner_id) = server_on(&pool, project_id).await?;

    // Enable AI off: an AI command OneUptime AI queued is failed with why, never handed out.
    let held = runner_job(
        project_id,
        runner_id,
        RunnerJobOrigin::AiInvestigation,
        RunbookStepType::Bash,
        json!({}),
    );
    queue(&store, &pool, &held, Some(JobLink::AiRun)).await?;
    assert_eq!(claim(&router, runner_id).await?, Value::Null);
    assert_eq!(
        job_status(&pool, held.job_id).await?,
        ("Failed".to_string(), Some(CLAIM_REFUSAL.to_string()))
    );

    // A Test access job (no AI run, no suggestion) is never held by Enable AI.
    let access_test = runner_job(
        project_id,
        runner_id,
        RunnerJobOrigin::AiInvestigation,
        RunbookStepType::Bash,
        json!({}),
    );
    queue(&store, &pool, &access_test, None).await?;
    let claimed = claim(&router, runner_id).await?;
    assert_eq!(claimed["jobId"], json!(access_test.job_id));
    let heartbeat = job_heartbeat(&router, runner_id, access_test.job_id).await?;
    assert_eq!(heartbeat, json!({ "status": "ok" }));

    // Enable AI on: a remediation command leaves, and runs while it stays on.
    set_enable_ai(&pool, project_id, true).await?;
    let remediation = runner_job(
        project_id,
        runner_id,
        RunnerJobOrigin::AiRemediation,
        RunbookStepType::Bash,
        json!({}),
    );
    queue(
        &store,
        &pool,
        &remediation,
        Some(JobLink::RemediationSuggestion),
    )
    .await?;
    let claimed = claim(&router, runner_id).await?;
    assert_eq!(claimed["jobId"], json!(remediation.job_id));
    let heartbeat = job_heartbeat(&router, runner_id, remediation.job_id).await?;
    assert_eq!(heartbeat, json!({ "status": "ok" }));

    // Turned off while the agent holds it: the next heartbeat tells the agent to stop, and the
    // lease is still renewed.
    set_enable_ai(&pool, project_id, false).await?;
    let heartbeat = job_heartbeat(&router, runner_id, remediation.job_id).await?;
    assert_eq!(
        heartbeat,
        json!({ "status": "ok", "stop": true, "reason": STOP_REASON })
    );
    assert_eq!(job_status(&pool, remediation.job_id).await?.0, "Running");

    // A runbook's own step is never held by Enable AI.
    let runbook_step = runner_job(
        project_id,
        runner_id,
        RunnerJobOrigin::Runbook,
        RunbookStepType::Bash,
        json!({}),
    );
    queue(&store, &pool, &runbook_step, None).await?;
    let claimed = claim(&router, runner_id).await?;
    assert_eq!(claimed["jobId"], json!(runbook_step.job_id));
    Ok(())
}

#[tokio::test]
async fn mcp_proxy_job_carries_the_decrypted_sign_in_in_the_runners_format() -> TestResult {
    let Some((_db, pool)) = pg_pool().await? else {
        return Ok(());
    };
    let project_id = seed_project(&pool, true).await?;
    let (store, router, runner_id) = server_on(&pool, project_id).await?;

    let bearer = format!("bearer-{}", Uuid::new_v4().simple());
    let header_value = format!("header-{}", Uuid::new_v4().simple());
    let client_secret = format!("client-{}", Uuid::new_v4().simple());
    let insert_server = |auth_type: &'static str, is_enabled: bool| {
        let pool = pool.clone();
        let bearer = encrypt(&bearer, ENCRYPTION_SECRET);
        // As Node saves them: each value encrypted, the names readable, the proxy's own
        // metadata beside them.
        let headers = json!({
            "X-Api-Key": encrypt(&header_value, ENCRYPTION_SECRET),
            "X-Empty": "",
            "_oneuptimeRunnerProxy": { "runnerId": runner_id.to_string() },
        });
        let client_secret = encrypt(&client_secret, ENCRYPTION_SECRET);
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "ExternalMcpServer" (
                       "_id", "createdAt", "updatedAt", "version", "projectId", "name", "url",
                       "authType", "bearerToken", "headers", "oauthTokenUrl", "oauthClientId",
                       "oauthClientSecret", "oauthScope", "isEnabled"
                   )
                   VALUES ($1, NOW(), NOW(), 1, $2, $3, 'http://mcp.internal:8080/mcp',
                           $4, $5, $6, 'https://auth.internal/token', 'client-id', $7,
                           'mcp.read', $8)"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(format!("MCP {auth_type}"))
            .bind(auth_type)
            .bind(bearer)
            .bind(headers)
            .bind(client_secret)
            .bind(is_enabled)
            .execute(&pool)
            .await?;
            Ok::<Uuid, Box<dyn std::error::Error>>(id)
        }
    };
    let proxy_job = |server_id: Uuid, transport_mode: &str, is_connection_test: bool| {
        runner_job(
            project_id,
            runner_id,
            RunnerJobOrigin::Runbook,
            RunbookStepType::McpProxy,
            json!({
                "serverId": server_id.to_string(),
                "transportMode": transport_mode,
                "isConnectionTest": is_connection_test,
                "operation": "ListTools",
                "requestId": Uuid::new_v4().simple().to_string(),
            }),
        )
    };

    // Bearer token: `Authorization: Bearer <token>`, the token kept out of the output.
    let server = insert_server("BearerToken", true).await?;
    let job = proxy_job(server, "PrivateHttp", false);
    queue(&store, &pool, &job, None).await?;
    let claimed = claim(&router, runner_id).await?;
    assert_eq!(claimed["jobId"], json!(job.job_id));
    assert_eq!(
        claimed["credential"],
        json!({
            "credentialType": "McpProxyHeaders",
            "headers": { "Authorization": format!("Bearer {bearer}") },
        })
    );
    assert_eq!(claimed["secretValues"], json!([bearer]));

    // Saved headers: decrypted value by value; empty values and the proxy's metadata stay out.
    let server = insert_server("Headers", true).await?;
    let job = proxy_job(server, "PrivateHttp", false);
    queue(&store, &pool, &job, None).await?;
    let claimed = claim(&router, runner_id).await?;
    assert_eq!(
        claimed["credential"],
        json!({
            "credentialType": "McpProxyHeaders",
            "headers": { "X-Api-Key": header_value },
        })
    );
    assert_eq!(claimed["secretValues"], json!([header_value]));

    // OAuth client credentials: the client, its secret decrypted.
    let server = insert_server("OAuthClientCredentials", true).await?;
    let job = proxy_job(server, "PrivateHttp", false);
    queue(&store, &pool, &job, None).await?;
    let claimed = claim(&router, runner_id).await?;
    assert_eq!(
        claimed["credential"],
        json!({
            "credentialType": "McpProxyHeaders",
            "oauth": {
                "tokenUrl": "https://auth.internal/token",
                "clientId": "client-id",
                "clientSecret": client_secret,
                "scope": "mcp.read",
            },
        })
    );
    assert_eq!(claimed["secretValues"], json!([client_secret]));

    // A server that is a program its Runner starts signs in with the program's environment. The
    // Runner is handed the program as the server's settings name it now, also for a job stored by
    // an older version, which holds one itself.
    let token = format!("program-{}", Uuid::new_v4().simple());
    let program = json!({
        "command": "/usr/local/bin/mcp-server",
        "args": ["--stdio"],
        "env": { "MCP_TOKEN": token, "MODE": "ro" },
    });
    let server = insert_server("BearerToken", true).await?;
    let save_program = async |proxy: Value| {
        sqlx::query(r#"UPDATE "ExternalMcpServer" SET "headers" = $2 WHERE "_id" = $1"#)
            .bind(server)
            .bind(json!({ "_oneuptimeRunnerProxy": proxy }))
            .execute(&pool)
            .await
    };
    save_program(json!({ "runnerId": runner_id.to_string(), "stdio": program })).await?;
    let mut older = proxy_job(server, "Stdio", false);
    older.payload["stdio"] = json!({ "command": "mcp-server-1", "env": { "MCP_TOKEN": "old" } });
    for job in [proxy_job(server, "Stdio", false), older] {
        queue(&store, &pool, &job, None).await?;
        let claimed = claim(&router, runner_id).await?;
        assert_eq!(claimed["jobId"], json!(job.job_id));
        assert_eq!(claimed["payload"]["stdio"], program);
        assert_eq!(claimed["payload"]["operation"], "ListTools");
        assert_eq!(claimed["credential"], Value::Null);
        assert_eq!(claimed["secretValues"], json!([token]));
        // The job, which people read, goes on without it.
        let stored: String = sqlx::query_scalar(
            r#"SELECT to_jsonb(job)::text FROM "RunnerJob" job WHERE "_id" = $1"#,
        )
        .bind(job.job_id)
        .fetch_one(&pool)
        .await?;
        assert!(!stored.contains(&token), "{stored}");
    }

    // One whose settings name no program any more is not sent.
    save_program(json!({ "runnerId": runner_id.to_string() })).await?;
    let job = proxy_job(server, "Stdio", false);
    queue(&store, &pool, &job, None).await?;
    assert_eq!(claim(&router, runner_id).await?, Value::Null);
    assert_eq!(
        job_status(&pool, job.job_id).await?,
        (
            "Failed".to_string(),
            Some("The settings of the External MCP Server no longer name a program for the Runner to start, so this proxy job was not sent to the Runner. Try again.".to_string())
        )
    );

    // A disabled server, or one of another project, is never handed to the Runner.
    let disabled = insert_server("BearerToken", true).await?;
    sqlx::query(r#"UPDATE "ExternalMcpServer" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .bind(disabled)
        .execute(&pool)
        .await?;
    let job = proxy_job(disabled, "PrivateHttp", false);
    queue(&store, &pool, &job, None).await?;
    assert_eq!(claim(&router, runner_id).await?, Value::Null);
    assert_eq!(
        job_status(&pool, job.job_id).await?,
        (
            "Failed".to_string(),
            Some(
                "The External MCP Server is disabled, so this proxy job was not sent to the Runner."
                    .to_string()
            )
        )
    );
    let job = proxy_job(Uuid::new_v4(), "PrivateHttp", false);
    queue(&store, &pool, &job, None).await?;
    assert_eq!(claim(&router, runner_id).await?, Value::Null);
    assert_eq!(
        job_status(&pool, job.job_id).await?.1.as_deref(),
        Some("The External MCP Server for this proxy job was not found in this project.")
    );

    // Enable AI off: a call is held, but Test connection still goes.
    set_enable_ai(&pool, project_id, false).await?;
    let server = insert_server("BearerToken", true).await?;
    let job = proxy_job(server, "PrivateHttp", false);
    queue(&store, &pool, &job, None).await?;
    assert_eq!(claim(&router, runner_id).await?, Value::Null);
    assert_eq!(
        job_status(&pool, job.job_id).await?.1.as_deref(),
        Some(CLAIM_REFUSAL)
    );
    let job = proxy_job(server, "PrivateHttp", true);
    queue(&store, &pool, &job, None).await?;
    let claimed = claim(&router, runner_id).await?;
    assert_eq!(claimed["jobId"], json!(job.job_id));
    assert_eq!(
        claimed["credential"]["headers"]["Authorization"],
        json!(format!("Bearer {bearer}"))
    );
    Ok(())
}

/// A server saved through the API (the CRUD service, as the Dashboard saves one) is handed to
/// the Runner with its token decrypted (#14466 finding 5).
#[tokio::test]
async fn an_mcp_server_saved_through_the_api_signs_in_with_its_own_token() -> TestResult {
    let Some((_db, pool)) = pg_pool().await? else {
        return Ok(());
    };
    let project_id = seed_project(&pool, true).await?;
    let (store, router, runner_id) = server_on(&pool, project_id).await?;
    let crud = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            hooks: PgHookRegistry::new(),
            ..PgServiceConfig::default()
        },
    );
    let table = find_table("ExternalMcpServer").ok_or("no ExternalMcpServer table")?;
    let token = format!("api-token-{}", Uuid::new_v4().simple());
    let mut saved_ids = Vec::new();
    for (auth_type, sign_in) in [
        ("BearerToken", json!({ "bearerToken": token })),
        ("Headers", json!({ "headers": { "X-Api-Key": token } })),
    ] {
        let mut row = json!({
            "projectId": project_id.to_string(),
            "name": format!("API {auth_type}"),
            "url": "http://mcp.internal:8080/mcp",
            "authType": auth_type,
        });
        if let (Some(row), Some(sign_in)) = (row.as_object_mut(), sign_in.as_object()) {
            row.extend(sign_in.clone());
        }
        let created = crud
            .create(
                table,
                row.as_object().cloned().unwrap_or_default(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("the saved server has an id")?;
        saved_ids.push(Uuid::parse_str(id)?);
    }

    // The token is stored encrypted, never as it was typed.
    let stored: Option<String> =
        sqlx::query_scalar(r#"SELECT "bearerToken" FROM "ExternalMcpServer" WHERE "_id" = $1"#)
            .bind(saved_ids[0])
            .fetch_one(&pool)
            .await?;
    assert!(
        stored.as_deref().is_some_and(|value| value != token),
        "the bearer token is encrypted at rest"
    );
    // So are the saved headers, value by value, as Node stored them; the names stay readable
    // (#14588).
    let stored: Option<Value> =
        sqlx::query_scalar(r#"SELECT "headers" FROM "ExternalMcpServer" WHERE "_id" = $1"#)
            .bind(saved_ids[1])
            .fetch_one(&pool)
            .await?;
    let stored = stored.ok_or("the headers are saved")?;
    let value = stored["X-Api-Key"]
        .as_str()
        .ok_or("the header is kept by its name")?;
    assert!(!value.contains(&token), "{stored}");
    assert_eq!(
        decrypt_strict(value, ENCRYPTION_SECRET).ok_or("not encrypted with this secret")?,
        token
    );
    // A server whose headers were saved before they were kept encrypted signs in with them.
    let legacy = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" ("_id", "version", "projectId", "name", "url", "authType", "headers", "isEnabled")
           VALUES ($1, 1, $2, 'Legacy', 'http://mcp.internal:8080/mcp', 'Headers', $3, true)"#,
    )
    .bind(legacy)
    .bind(project_id)
    .bind(json!({ "X-Api-Key": token }))
    .execute(&pool)
    .await?;

    for (server_id, expected_headers) in [
        (
            saved_ids[0],
            json!({ "Authorization": format!("Bearer {token}") }),
        ),
        (saved_ids[1], json!({ "X-Api-Key": token })),
        (legacy, json!({ "X-Api-Key": token })),
    ] {
        let job = runner_job(
            project_id,
            runner_id,
            RunnerJobOrigin::Runbook,
            RunbookStepType::McpProxy,
            json!({
                "serverId": server_id.to_string(),
                "transportMode": "PrivateHttp",
                "operation": "ListTools",
                "requestId": Uuid::new_v4().simple().to_string(),
            }),
        );
        queue(&store, &pool, &job, None).await?;
        let claimed = claim(&router, runner_id).await?;
        assert_eq!(claimed["jobId"], json!(job.job_id));
        assert_eq!(
            claimed["credential"],
            json!({ "credentialType": "McpProxyHeaders", "headers": expected_headers })
        );
        assert_eq!(claimed["secretValues"], json!([token]));
    }
    Ok(())
}

/// Regression test for `A4-T6-03`: a worker tick or stale `upsert_job` must NEVER reset a
/// `Claimed`/`Running` `RunnerJob` back to `Pending` or wipe `leaseExpiresAt`, and a second
/// Runner must never be able to claim the same job concurrently.
#[tokio::test]
async fn worker_tick_and_stale_upsert_never_reset_claimed_runner_job_to_pending() -> TestResult {
    let Some((_db, pool)) = pg_pool().await? else {
        return Ok(());
    };
    let project_id = seed_project(&pool, true).await?;
    let (store, router, runner_id) = server_on(&pool, project_id).await?;

    // Register a second project Runner to verify it can never double-claim the job.
    let second_runner_id = Uuid::new_v4();
    let second_runner_key = "w6-second-project-runner-key-0123456789";
    store
        .upsert_runner(&RegisteredRunner {
            id: second_runner_id,
            project_id: Some(project_id),
            key: second_runner_key.to_owned(),
            is_global_runner: false,
            is_kubernetes_agent: false,
            cluster_identifier: None,
            capabilities: RunnerCapabilitySet::default(),
            version: None,
            host_info: json!({}),
            takes_code_fixes: None,
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: Some(Utc::now()),
        })
        .await?;

    let (raw_engine, _queue) = RunbookExecutionEngine::in_memory();
    let engine = Arc::new(raw_engine);
    let worker = RunbookJobExecutor::with_pg_store(Arc::clone(&engine), Arc::clone(&store));

    let runbook_id = Uuid::new_v4();
    let runbook = Runbook {
        id: runbook_id,
        project_id,
        name: "Concurrent Claim Safety".to_owned(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        schedule_interval_secs: None,
        next_scheduled_run_at: None,
        steps: vec![RunbookStep {
            id: "bash-1".to_owned(),
            name: "Run script".to_owned(),
            step_type: RunbookStepType::Bash.into(),
            script: "echo hello".to_owned(),
            payload: json!({}),
            runner_id: Some(runner_id),
            claim_timeout_ms: Some(120_000),
            timeout_in_ms: 120_000,
            continue_on_error: false,
            order: Some(0),
            require_approval_before_running: false,
            require_approval: false,
        }],
    };
    store.upsert_runbook(&runbook).await?;
    engine.upsert_runbook(runbook);

    let now = Utc::now();
    let exec = engine
        .start_execution(
            StartRunbookRequest {
                project_id,
                runbook_id,
                trigger_type: RunbookTriggerType::Manual,
                triggered_by_user_id: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                inputs_body: None,
                raw_body_len: None,
                trigger_details: None,
            },
            now,
        )
        .await?;
    store.upsert_execution(&exec).await?;

    // Tick 1: worker creates and persists the new Pending RunnerJob.
    worker.execute_by_id(exec.id).await?;
    let stale_pending_job = store
        .latest_step_job(exec.id, "bash-1")
        .await?
        .ok_or("the step sent no job")?;
    assert_eq!(stale_pending_job.status, RunnerJobStatus::Pending);

    // Runner 1 claims the job via HTTP ingress -> status = Claimed, leaseExpiresAt populated.
    let claimed = claim(&router, runner_id).await?;
    assert_eq!(claimed["jobId"], json!(stale_pending_job.job_id));
    let (claimed_job, claimed_by) = store
        .get_job(stale_pending_job.job_id)
        .await?
        .ok_or("claimed job must exist")?;
    assert_eq!(claimed_job.status, RunnerJobStatus::Claimed);
    assert_eq!(claimed_by, Some(runner_id));
    let lease_before = claimed_job
        .lease_expires_at
        .ok_or("claimed job must have leaseExpiresAt")?;

    // 1. Direct stale upsert_job with the old Pending snapshot must NOT regress Claimed -> Pending
    //    or wipe leaseExpiresAt!
    store.upsert_job(&stale_pending_job, None, None).await?;
    let (after_stale_upsert, after_claimer) = store
        .get_job(stale_pending_job.job_id)
        .await?
        .ok_or("job must still exist")?;
    assert_eq!(after_stale_upsert.status, RunnerJobStatus::Claimed);
    assert_eq!(after_claimer, Some(runner_id));
    assert_eq!(after_stale_upsert.lease_expires_at, Some(lease_before));

    // 2. Strict source-state timeout guard for Pending must refuse to time out a Claimed job.
    let timed_out = store
        .timeout_job_from_status(
            stale_pending_job.job_id,
            &[RunnerJobStatus::Pending],
            "stale unclaimed timeout",
            Utc::now(),
        )
        .await?;
    assert!(
        !timed_out,
        "Pending-only timeout guard must not overwrite a Claimed job"
    );

    // 3. Another worker tick while Claimed must NOT touch the PG RunnerJob or wipe its lease.
    worker.execute_by_id(exec.id).await?;
    let (after_tick2, after_tick2_claimer) = store
        .get_job(stale_pending_job.job_id)
        .await?
        .ok_or("job must still exist after tick 2")?;
    assert_eq!(after_tick2.status, RunnerJobStatus::Claimed);
    assert_eq!(after_tick2_claimer, Some(runner_id));
    assert_eq!(after_tick2.lease_expires_at, Some(lease_before));
    let sent: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "RunnerJob" WHERE "runbookExecutionId" = $1"#)
            .bind(exec.id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sent, 1, "the step sent its job once");

    // 4. Second Runner polling for work must NOT be able to double-claim the job.
    let (status, second_claim) = send(
        &router,
        "/runner-ingest/claim-next-job",
        json!({
            "agentId": second_runner_id.to_string(),
            "agentKey": second_runner_key,
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second_claim["job"], Value::Null);
    Ok(())
}

/// Regression test for `A4-T6-08`: submitting a job result to a replica whose in-memory engine
/// has NO `resolved_secret_values` must still reload `RunbookVariable` (global + local) and
/// `ExternalMcpServer` (`bearerToken`, `oauthClientSecret`, `headers`, `stdio.env`) secrets from
/// PostgreSQL and scrub every one of them from `output` and `errorMessage`.
#[tokio::test]
async fn job_result_reloads_runbook_variable_and_external_mcp_secrets_from_postgres() -> TestResult
{
    let Some((_db, pool)) = pg_pool().await? else {
        return Ok(());
    };
    let project_id = seed_project(&pool, true).await?;
    let (store, claim_router, runner_id) = server_on(&pool, project_id).await?;

    // Build a second independent replica Router (simulating a different pod / post-restart replica)
    // whose in-memory engine has NEVER seen the claim or its `resolved_secret_values`.
    let result_replica = PgRunbookServerState::with_store(
        Arc::clone(&store),
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        format!("w6-replica-2-{}:", Uuid::new_v4().simple()),
        Arc::new(LocalCacheBackend::new(64)),
    );
    let result_router = result_replica.router();

    // Part A: RunbookVariable secrets (both global and runbook-local).
    let runbook_id = Uuid::new_v4();
    let runbook = Runbook {
        id: runbook_id,
        project_id,
        name: "Secret Reload Runbook".to_owned(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        schedule_interval_secs: None,
        next_scheduled_run_at: None,
        steps: vec![RunbookStep {
            id: "bash-secrets".to_owned(),
            name: "Run with secrets".to_owned(),
            step_type: RunbookStepType::Bash.into(),
            script: "echo {{global.variables.GLOBAL_TOKEN}} {{local.variables.LOCAL_PASS}}"
                .to_owned(),
            payload: json!({}),
            runner_id: Some(runner_id),
            claim_timeout_ms: Some(120_000),
            timeout_in_ms: 120_000,
            continue_on_error: false,
            order: Some(0),
            require_approval_before_running: false,
            require_approval: false,
        }],
    };
    store.upsert_runbook(&runbook).await?;

    let global_secret = "super-secret-global-token-778899";
    let local_secret = "super-secret-local-pass-445566";
    store
        .upsert_runbook_variable(&RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: None,
            name: "GLOBAL_TOKEN".to_owned(),
            is_secret: true,
            value: None,
            secret_value: Some(global_secret.to_owned()),
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: vec![runner_id],
        })
        .await?;
    store
        .upsert_runbook_variable(&RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: Some(runbook_id),
            name: "LOCAL_PASS".to_owned(),
            is_secret: true,
            value: None,
            secret_value: Some(local_secret.to_owned()),
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: vec![runner_id],
        })
        .await?;

    let (raw_engine, _queue) = RunbookExecutionEngine::in_memory();
    let engine = Arc::new(raw_engine);
    engine.upsert_runbook(runbook);
    let exec = engine
        .start_execution(
            StartRunbookRequest {
                project_id,
                runbook_id,
                trigger_type: RunbookTriggerType::Manual,
                triggered_by_user_id: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                inputs_body: None,
                raw_body_len: None,
                trigger_details: None,
            },
            Utc::now(),
        )
        .await?;
    store.upsert_execution(&exec).await?;

    let mut bash_job = runner_job(
        project_id,
        runner_id,
        RunnerJobOrigin::Runbook,
        RunbookStepType::Bash,
        json!({}),
    );
    bash_job.runbook_execution_id = Some(exec.id);
    bash_job.script =
        "echo {{global.variables.GLOBAL_TOKEN}} {{local.variables.LOCAL_PASS}}".to_owned();
    queue(&store, &pool, &bash_job, None).await?;

    let claimed = claim(&claim_router, runner_id).await?;
    assert_eq!(claimed["jobId"], json!(bash_job.job_id));

    // Submit result on the SECOND replica whose engine has never seen the claim.
    let (status, resp) = send(
        &result_router,
        &format!("/runner-ingest/job/{}/result", bash_job.job_id),
        json!({
            "agentId": runner_id.to_string(),
            "agentKey": RUNNER_KEY,
            "success": false,
            "output": format!("leaked {global_secret} and {local_secret}"),
            "errorMessage": format!("failed with {global_secret} / {local_secret}"),
            "exitCode": 1,
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resp}");
    assert_eq!(resp["accepted"], json!(true));

    let (stored_bash, _) = store
        .get_job(bash_job.job_id)
        .await?
        .ok_or("bash job must exist")?;
    let bash_res = stored_bash.result.ok_or("bash result must be stored")?;
    assert!(
        !bash_res.output.contains(global_secret) && !bash_res.output.contains(local_secret),
        "RunbookVariable secrets must be redacted from output: {}",
        bash_res.output
    );
    let bash_err = bash_res.error_message.unwrap_or_default();
    assert!(
        !bash_err.contains(global_secret) && !bash_err.contains(local_secret),
        "RunbookVariable secrets must be redacted from errorMessage: {bash_err}"
    );

    // Part B: ExternalMcpServer credentials (bearerToken, oauthClientSecret, headers Bearer inner,
    // the environment of a program in the server's settings, and in a job stored before it was
    // left to them).
    let mcp_bearer = "mcp-bearer-secret-998877";
    let mcp_oauth = "mcp-oauth-client-secret-665544";
    let mcp_hdr_inner = "mcp-header-inner-token-332211";
    let stdio_env_secret = "mcp-stdio-env-secret-112233";
    let older_env_secret = "mcp-older-env-secret-445566";
    let server_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer"
           ("_id", "version", "projectId", "name", "url", "authType",
            "bearerToken", "oauthClientSecret", "headers", "isEnabled")
           VALUES ($1, 1, $2, 'Private MCP', 'http://mcp.internal:8080/mcp', 'BearerToken',
                   $3, $4, $5, true)"#,
    )
    .bind(server_id)
    .bind(project_id)
    .bind(encrypt(mcp_bearer, ENCRYPTION_SECRET))
    .bind(encrypt(mcp_oauth, ENCRYPTION_SECRET))
    .bind(json!({
        "Authorization": encrypt(&format!("Bearer {mcp_hdr_inner}"), ENCRYPTION_SECRET),
        "_oneuptimeRunnerProxy": { "stdio": { "env": { "MCP_SECRET": stdio_env_secret } } },
    }))
    .execute(&pool)
    .await?;

    let mcp_job = runner_job(
        project_id,
        runner_id,
        RunnerJobOrigin::Runbook,
        RunbookStepType::McpProxy,
        json!({
            "serverId": server_id.to_string(),
            "transportMode": "PrivateHttp",
            "operation": "CallTool",
            "stdio": { "env": { "MCP_SECRET": older_env_secret } },
            "requestId": Uuid::new_v4().simple().to_string(),
        }),
    );
    queue(&store, &pool, &mcp_job, None).await?;
    let claimed_mcp = claim(&claim_router, runner_id).await?;
    assert_eq!(claimed_mcp["jobId"], json!(mcp_job.job_id));

    // Submit result on the SECOND replica.
    let (status, resp) = send(
        &result_router,
        &format!("/runner-ingest/job/{}/result", mcp_job.job_id),
        json!({
            "agentId": runner_id.to_string(),
            "agentKey": RUNNER_KEY,
            "success": true,
            "output": format!("b={mcp_bearer} o={mcp_oauth} h={mcp_hdr_inner} e={stdio_env_secret} {older_env_secret}"),
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resp}");
    assert_eq!(resp["accepted"], json!(true));

    let (stored_mcp, _) = store
        .get_job(mcp_job.job_id)
        .await?
        .ok_or("mcp job must exist")?;
    let mcp_out = stored_mcp.result.ok_or("mcp result must be stored")?.output;
    for secret in [
        mcp_bearer,
        mcp_oauth,
        mcp_hdr_inner,
        stdio_env_secret,
        older_env_secret,
    ] {
        assert!(
            !mcp_out.contains(secret),
            "ExternalMcpServer secret `{secret}` leaked into output: {mcp_out}"
        );
    }
    Ok(())
}

/// Regression test for `A4-T6-09`: naming a Global Runner UUID on a Bash/SSH/Kubernetes step
/// must be REFUSED, and naming a Global Runner UUID on a JavaScript step must resolve to
/// `StepRunnerResolution::Global` (`runsOnGlobalRunner = true`, 5-minute timeout cap, and
/// `Project.useGlobalRunners` enforcement).
#[tokio::test]
async fn global_runner_uuid_is_refused_for_bash_ssh_k8s_and_clamped_for_js() -> TestResult {
    let Some((_db, pool)) = pg_pool().await? else {
        return Ok(());
    };
    let project_id = seed_project(&pool, true).await?;
    let (store, _router, project_runner_id) = server_on(&pool, project_id).await?;

    // Mark the project Runner as default to confirm picking a Global Runner UUID does NOT
    // silently bypass refusal or fall back to Custom(global_id).
    sqlx::query(r#"UPDATE "Runner" SET "isProjectDefault" = TRUE WHERE "_id" = $1"#)
        .bind(project_runner_id)
        .execute(&pool)
        .await?;

    // Seed a Global Runner that can run runbooks.
    let global_runner_id = Uuid::new_v4();
    store
        .upsert_runner(&RegisteredRunner {
            id: global_runner_id,
            project_id: None,
            key: "w6-global-runner-key-0123456789".to_owned(),
            is_global_runner: true,
            is_kubernetes_agent: false,
            cluster_identifier: None,
            capabilities: RunnerCapabilitySet {
                can_run_runbooks: true,
                can_run_code_fix_tasks: false,
                can_run_ai_commands: false,
            },
            version: None,
            host_info: json!({}),
            takes_code_fixes: None,
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: Some(Utc::now()),
        })
        .await?;

    // 1. Bash, SSH, Kubernetes picking the Global Runner UUID MUST be refused!
    for disallowed in [
        RunbookStepType::Bash,
        RunbookStepType::Ssh,
        RunbookStepType::Kubernetes,
    ] {
        let res = store
            .resolve_step_runner_choice(project_id, disallowed, Some(global_runner_id), false)
            .await?;
        let name = disallowed.name();
        assert_eq!(
            res,
            StepRunnerResolution::Refused(format!("This {name} step picks the Global Runner, but global Runners run JavaScript steps only: {name} steps run on a Runner of your own, inside your network. Pick one of your Runners for the step."))
        );
    }

    // 2. JavaScript picking the Global Runner UUID MUST resolve to Global (NOT Custom(global_id))!
    let js_res = store
        .resolve_step_runner_choice(
            project_id,
            RunbookStepType::JavaScript,
            Some(global_runner_id),
            false,
        )
        .await?;
    assert_eq!(js_res, StepRunnerResolution::Global);

    // 3. Running a JavaScript step that named the Global Runner UUID with a 10-minute timeout
    //    must clamp to 5 minutes (300_000 ms), clear targetAgentId, and set runsOnGlobalRunner = TRUE!
    let (raw_engine, _queue) = RunbookExecutionEngine::in_memory();
    let engine = Arc::new(raw_engine);
    let worker = RunbookJobExecutor::with_pg_store(Arc::clone(&engine), Arc::clone(&store));

    let runbook_id = Uuid::new_v4();
    let runbook = Runbook {
        id: runbook_id,
        project_id,
        name: "Global JS Clamping".to_owned(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        schedule_interval_secs: None,
        next_scheduled_run_at: None,
        steps: vec![RunbookStep {
            id: "js-global".to_owned(),
            name: "Long JS".to_owned(),
            step_type: RunbookStepType::JavaScript.into(),
            script: "return 42;".to_owned(),
            payload: json!({}),
            runner_id: Some(global_runner_id),
            claim_timeout_ms: Some(60_000),
            timeout_in_ms: 600_000,
            continue_on_error: false,
            order: Some(0),
            require_approval_before_running: false,
            require_approval: false,
        }],
    };
    store.upsert_runbook(&runbook).await?;
    engine.upsert_runbook(runbook);

    let exec = engine
        .start_execution(
            StartRunbookRequest {
                project_id,
                runbook_id,
                trigger_type: RunbookTriggerType::Manual,
                triggered_by_user_id: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                inputs_body: None,
                raw_body_len: None,
                trigger_details: None,
            },
            Utc::now(),
        )
        .await?;
    store.upsert_execution(&exec).await?;
    worker.execute_by_id(exec.id).await?;

    let row: (Option<Uuid>, bool, i32) = sqlx::query_as(
        r#"SELECT "targetAgentId", "runsOnGlobalRunner", "timeoutInMs"
           FROM "RunnerJob" WHERE "runbookExecutionId" = $1"#,
    )
    .bind(exec.id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.0, None, "global Runner job must not bind targetAgentId");
    assert!(row.1, "runsOnGlobalRunner must be TRUE");
    assert_eq!(row.2, 300_000, "global Runner timeout must clamp to 5 min");

    // 4. Turning off Project.useGlobalRunners must refuse JavaScript picking Global Runner UUID!
    sqlx::query(r#"UPDATE "Project" SET "useGlobalRunners" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let refused_off = store
        .resolve_step_runner_choice(
            project_id,
            RunbookStepType::JavaScript,
            Some(global_runner_id),
            false,
        )
        .await?;
    assert_eq!(
        refused_off,
        StepRunnerResolution::Refused("This JavaScript step picks the Global Runner, and this project does not use global Runners. Pick one of your Runners for the step, or turn global Runners on under Runbooks → Runners.".to_owned())
    );
    Ok(())
}
