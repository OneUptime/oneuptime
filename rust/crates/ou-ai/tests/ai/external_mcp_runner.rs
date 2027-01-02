//! Test connection of a server behind the project's Runner, end to end: the server row saved
//! through the CRUD API, the check sending its `McpProxy` jobs (Node's `McpRunnerProxyClient`
//! with `isConnectionTest`), the server's Runner ingress handing each job out with the
//! server's own token (`prepareMcpProxyClaim`), the Rust Runner running it against an MCP
//! server that takes only that token, and its result read back into the check.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt;
use ou_ai::external_mcp::check::{record_connection, run_connection_check};
use ou_ai::external_mcp::store::{ExternalMcpServerStore, PgExternalMcpServerStore};
use ou_ai::external_mcp::toolkit::{
    ExternalMcpAccess, McpPurpose, McpRunToolkit, McpServerAllowance, CALL_MCP_TOOL,
};
use ou_ai::store::memory::InMemoryProject;
use ou_config::EnvSource;
use ou_http_kit::AllowlistEntry;
use ou_model_hooks::runner_job::RunnerJobHooks;
use ou_runbook::{
    ClaimedRunnerJob, DefaultWorkerStepExecutor, PgRunbookServerState, PgRunbookStore,
    RegisteredRunner, RunnerCapabilitySet, RunnerConfig, RunnerConnectionStatus,
    RunnerStepExecutor, ServerSecurityConfig,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::task::JoinHandle;
use tower::ServiceExt;
use uuid::Uuid;

use crate::common::{encryption_secret, Backing, Stores, TestResult, OTHER_USER, PROJECT, USER};
use crate::external_mcp_client::{fake_mcp, settings_reaching_loopback, Answers, TOKEN};
use crate::hooks::{ids_read, member, object, registry, table};

/// The key the project's Runner signs in to the Runner ingress with.
const RUNNER_KEY: &str = "w5b-mcp-client-runner-key-0123456789";

type Failure = Box<dyn std::error::Error>;

/// `body` posted to the Runner ingress at `uri`.
async fn send(router: &Router, uri: &str, body: Value) -> Result<(StatusCode, Value), Failure> {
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

/// The server's Runner ingress, on `pool` and the same secret, and the project's Runner.
pub(crate) async fn ingress_and_runner(pool: &PgPool) -> Result<(Router, Uuid), Failure> {
    let runbook_store = Arc::new(
        PgRunbookStore::new(pool.clone()).with_encryption_secrets(encryption_secret(), None),
    );
    let ingress = PgRunbookServerState::with_store(
        Arc::clone(&runbook_store),
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        format!("w5b-mcp-client-{}:", Uuid::new_v4().simple()),
        Arc::new(ou_cache::LocalCacheBackend::new(64)),
    )
    .router();
    let runner_id = Uuid::new_v4();
    runbook_store
        .upsert_runner(&RegisteredRunner {
            id: runner_id,
            project_id: Some(PROJECT),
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
    Ok((ingress, runner_id))
}

/// What each of `jobs` asks of its MCP server.
fn operations(jobs: &[ClaimedRunnerJob]) -> Vec<&str> {
    jobs.iter()
        .filter_map(|job| job.payload["operation"].as_str())
        .collect()
}

/// What the project's Runner runs its jobs with: it may reach this machine.
pub(crate) fn runner_reaching_loopback() -> Result<RunnerStepExecutor, Failure> {
    let config = RunnerConfig::from_env(&EnvSource::new())?;
    let mut runner = RunnerStepExecutor::new(config, RUNNER_KEY);
    runner.mcp_egress_allowlist =
        vec![AllowlistEntry::Ipv4Cidr(u32::from(Ipv4Addr::LOCALHOST), 32)];
    Ok(runner)
}

/// The project's Runner while `work` goes on: it claims each job, runs it as `runner` does and
/// reports what it found. The jobs it was handed.
pub(crate) async fn run_jobs_during<T>(
    work: &JoinHandle<T>,
    ingress: &Router,
    runner_id: Uuid,
    runner: &RunnerStepExecutor,
) -> Result<Vec<ClaimedRunnerJob>, Failure> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut jobs = Vec::new();
    while !work.is_finished() {
        if tokio::time::Instant::now() > deadline {
            work.abort();
            return Err("the Runner's work did not end within a minute".into());
        }
        let (status, claimed) = send(
            ingress,
            "/runner-ingest/claim-next-job",
            json!({
                "agentId": runner_id.to_string(),
                "agentKey": RUNNER_KEY,
                "features": ["mcp-proxy"],
            }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{claimed}");
        if claimed["job"].is_null() {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        }
        let job: ClaimedRunnerJob = serde_json::from_value(claimed["job"].clone())?;
        let result = runner.execute(&job).await;
        let (status, answer) = send(
            ingress,
            &format!("/runner-ingest/job/{}/result", job.job_id),
            json!({
                "agentId": runner_id.to_string(),
                "agentKey": RUNNER_KEY,
                "success": result.success,
                "output": result.output,
                "exitCode": result.exit_code,
                "errorMessage": result.error_message,
            }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        jobs.push(job);
    }
    Ok(jobs)
}

#[tokio::test]
async fn a_server_behind_the_project_s_runner_is_tested_through_it_with_its_own_token() -> TestResult
{
    let stores = ou_testkit::or_skip!(Stores::postgres_with(registry()?).await?);
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let Backing::Postgres { pool, service, .. } = &stores.backing else {
        return Err("not on PostgreSQL".into());
    };
    let (ingress, runner_id) = ingress_and_runner(pool).await?;

    // An MCP server only the Runner reaches, taking only the server's own token; saved through
    // the CRUD API as the Dashboard saves it.
    let fake = fake_mcp(Answers::Json, Some(format!("Bearer {TOKEN}"))).await?;
    let admin = member(USER, &["ProjectAdmin"]);
    let created = service
        .create(
            table("ExternalMcpServer")?,
            object(json!({
                "projectId": PROJECT.to_string(),
                "name": "kagent in the cluster",
                "url": "http://kagent.kagent.svc:8083/mcp",
                "authType": "BearerToken",
                "bearerToken": TOKEN,
                "headers": {"_oneuptimeRunnerProxy": {
                    "runnerId": runner_id.to_string(),
                    "transportMode": "PrivateHttp",
                    "targetUrl": fake.url,
                    "allowPrivateNetwork": true,
                }},
            })),
            &admin,
            Vec::new(),
        )
        .await?;
    let id = Uuid::parse_str(
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("the saved server has an id")?,
    )?;

    // Test connection, as the route runs it for the project's admin.
    let store =
        PgExternalMcpServerStore::new(pool.clone(), Arc::clone(service), encryption_secret(), None);
    let server = store
        .server_to_test(id, &admin)
        .await?
        .ok_or("the admin's server is found")?;
    let check = tokio::spawn(async move {
        let check = run_connection_check(&store, &server, &settings_reaching_loopback()).await;
        if let Ok(check) = &check {
            record_connection(&store, &server, check).await;
        }
        check
    });

    // The project's Runner: it claims each job, runs it, and reports what it found.
    let runner = runner_reaching_loopback()?;
    let jobs = run_jobs_during(&check, &ingress, runner_id, &runner).await?;
    for job in &jobs {
        // Handed out with the server's own token, decrypted, for a test that Enable AI does
        // not hold back.
        assert_eq!(
            (&job.credential, &job.payload["isConnectionTest"]),
            (
                &Some(
                    json!({"credentialType": "McpProxyHeaders", "headers": {"Authorization": format!("Bearer {TOKEN}")}})
                ),
                &json!(true),
            )
        );
        assert_eq!(job.secret_values, [TOKEN]);
    }
    let check = check.await??;

    assert_eq!(
        (check.is_connected, check.message.as_str(), check.failure_kind),
        (
            true,
            "Connected to \"kagent\" over Streamable HTTP. It offers 3 tools, 1 of them only reads.",
            None
        ),
        "{check:?}"
    );
    // The handshake, then each page of tools: a job each.
    assert_eq!(operations(&jobs), ["Initialize", "ListTools", "ListTools"]);
    // The server was reached by the Runner with the token, as OneUptime AI.
    let initialized = fake.seen_rpc("initialize");
    assert!(!initialized.is_empty());
    for seen in initialized {
        assert_eq!(
            (seen.header("authorization"), seen.header("user-agent"),),
            (
                Some(format!("Bearer {TOKEN}").as_str()),
                Some("OneUptime/18.8.0 (+https://oneuptime.com)"),
            )
        );
        assert_eq!(
            serde_json::from_str::<Value>(&seen.body)?["params"]["clientInfo"],
            json!({"name": "oneuptime-ai", "version": "18.8.0", "title": "OneUptime AI"})
        );
    }

    // What the test found is written to the server's row; each job ended as it should.
    let (connected_at, transport, tools): (Option<chrono::DateTime<Utc>>, Option<String>, Option<Value>) =
        sqlx::query_as(
            r#"SELECT "lastConnectedAt", "transport", "tools" FROM "ExternalMcpServer" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(pool)
        .await?;
    assert!(connected_at.is_some());
    assert_eq!(transport.as_deref(), Some("StreamableHttp"));
    assert_eq!(
        tools.and_then(|tools| tools.as_array().map(Vec::len)),
        Some(3)
    );
    let statuses: Vec<String> = sqlx::query_scalar(
        r#"SELECT "status" FROM "RunnerJob" WHERE "projectId" = $1 AND "stepType" = 'McpProxy' ORDER BY "createdAt""#,
    )
    .bind(PROJECT)
    .fetch_all(pool)
    .await?;
    assert_eq!(statuses, ["Succeeded", "Succeeded", "Succeeded"]);
    Ok(())
}

/// An MCP server that is a program, for `bash -c`: a tool that only reads, and answers with the
/// token it was started with.
const PROGRAM: &str = r#"while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*) printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","serverInfo":{"name":"kagent","version":"1"},"capabilities":{"tools":{}}}}' ;;
    *'"method":"tools/list"'*) printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"get_pod_logs","inputSchema":{"type":"object","properties":{"pod":{"type":"string"}}},"annotations":{"readOnlyHint":true}}]}}' ;;
    *'"method":"tools/call"'*) printf '{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"read with %s"}]}}\n' "$KAGENT_TOKEN" ;;
  esac
done"#;

/// What a conversation asks of an MCP server that the project's Runner starts is kept as that
/// conversation's: the person who asked reads it, and nobody else. The Runner is handed the
/// program with its environment as it picks a call up, and what is kept holds neither.
#[tokio::test]
async fn a_call_through_a_runner_is_kept_as_its_run_s_without_the_server_s_secrets() -> TestResult {
    let mut hooks = registry()?;
    hooks.register("RunnerJob", Arc::new(RunnerJobHooks::new(None)))?;
    let stores = ou_testkit::or_skip!(Stores::postgres_with(hooks).await?);
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let Backing::Postgres { pool, service, .. } = &stores.backing else {
        return Err("not on PostgreSQL".into());
    };
    let (ingress, runner_id) = ingress_and_runner(pool).await?;
    let program = json!({
        "command": "bash",
        "args": ["-c", PROGRAM],
        "env": {"KAGENT_TOKEN": TOKEN},
    });
    service
        .create(
            table("ExternalMcpServer")?,
            object(json!({
                "projectId": PROJECT.to_string(),
                "name": "kagent",
                "url": "http://kagent.kagent.svc:8083/mcp",
                "authType": "None",
                "headers": {"_oneuptimeRunnerProxy": {
                    "runnerId": runner_id.to_string(),
                    "transportMode": "Stdio",
                    "stdio": program,
                }},
            })),
            &member(USER, &["ProjectAdmin"]),
            Vec::new(),
        )
        .await?;
    let run: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "userId")
           VALUES (1, $1, 'Chat', 'Running', $2) RETURNING "_id""#,
    )
    .bind(PROJECT)
    .bind(USER)
    .fetch_one(pool)
    .await?;

    let mut settings = settings_reaching_loopback();
    settings.ai_run_id = Some(run);
    let access = ExternalMcpAccess {
        store: Arc::new(PgExternalMcpServerStore::new(
            pool.clone(),
            Arc::clone(service),
            encryption_secret(),
            None,
        )),
        settings,
    };
    let every = McpServerAllowance::Every;
    let toolkit = McpRunToolkit::for_run(access, PROJECT, &every, McpPurpose::Investigation)
        .await?
        .ok_or("the project has a server")?;
    let call = tokio::spawn(async move {
        let logs =
            json!({"server": "kagent", "tool": "get_pod_logs", "arguments": {"pod": "web-1"}});
        toolkit.execute(CALL_MCP_TOOL, &object(logs)).await
    });
    let mut config = RunnerConfig::from_env(&EnvSource::new())?;
    config.mcp_stdio_allowlist = vec!["bash".to_string()];
    let runner = RunnerStepExecutor::new(config, RUNNER_KEY);
    let jobs = run_jobs_during(&call, &ingress, runner_id, &runner).await?;

    // The program was started with its token, which its answer is told without.
    let read = call.await?;
    assert!(read.success, "{read:?}");
    assert!(read.text.contains("read with [REDACTED]"), "{}", read.text);
    assert_eq!(operations(&jobs).last(), Some(&"CallTool"));
    for job in &jobs {
        assert_eq!(job.payload["stdio"], program);
        assert_eq!(job.credential, None);
        assert_eq!(job.secret_values, [TOKEN]);
    }

    let kept: Vec<(Option<Uuid>, String)> =
        sqlx::query_as(r#"SELECT "aiRunId", to_jsonb(job)::text FROM "RunnerJob" job"#)
            .fetch_all(pool)
            .await?;
    assert_eq!(kept.len(), jobs.len());
    for (kept_for, job) in &kept {
        assert_eq!(kept_for, &Some(run), "{job}");
        assert!(!job.contains(TOKEN) && !job.contains("stdio\""), "{job}");
    }
    for (reader, calls) in [
        (member(USER, &["ProjectMember"]), kept.len()),
        (member(OTHER_USER, &["ProjectOwner"]), 0),
        (member(OTHER_USER, &["ReadRunbookExecution"]), 0),
    ] {
        let read = ids_read(service, table("RunnerJob")?, json!({}), &reader).await?;
        assert_eq!(read.len(), calls, "{reader:?}");
    }
    Ok(())
}
