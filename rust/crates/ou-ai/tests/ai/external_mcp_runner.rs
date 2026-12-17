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
use ou_ai::store::memory::InMemoryProject;
use ou_config::EnvSource;
use ou_http_kit::AllowlistEntry;
use ou_runbook::{
    ClaimedRunnerJob, DefaultWorkerStepExecutor, PgRunbookServerState, PgRunbookStore,
    RegisteredRunner, RunnerCapabilitySet, RunnerConfig, RunnerConnectionStatus,
    RunnerStepExecutor, ServerSecurityConfig,
};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use crate::common::{encryption_secret, Backing, Stores, TestResult, PROJECT, USER};
use crate::external_mcp_client::{fake_mcp, settings_reaching_loopback, Answers, TOKEN};
use crate::hooks::{member, object, registry, table};

/// The key the project's Runner signs in to the Runner ingress with.
const RUNNER_KEY: &str = "w5b-mcp-client-runner-key-0123456789";

/// `body` posted to the Runner ingress at `uri`.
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

    // The server's Runner ingress, on the same database and secret, and the project's Runner.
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
            takes_code_fixes: false,
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: Some(Utc::now()),
            diagnostic_log_lines: Vec::new(),
        })
        .await?;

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
    let mut runner =
        RunnerStepExecutor::new(RunnerConfig::from_env(&EnvSource::new())?, RUNNER_KEY);
    runner.mcp_egress_allowlist =
        vec![AllowlistEntry::Ipv4Cidr(u32::from(Ipv4Addr::LOCALHOST), 32)];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut operations = Vec::new();
    while !check.is_finished() {
        if tokio::time::Instant::now() > deadline {
            check.abort();
            return Err("the check did not end within a minute".into());
        }
        let (status, claimed) = send(
            &ingress,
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
        operations.push(job.payload["operation"].clone());
        let result = runner.execute(&job).await;
        let (status, answer) = send(
            &ingress,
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
    assert_eq!(
        operations,
        [json!("Initialize"), json!("ListTools"), json!("ListTools")]
    );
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
