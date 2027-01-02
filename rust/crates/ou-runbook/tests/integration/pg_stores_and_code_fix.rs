//! Live PostgreSQL, Valkey, `WorkerRuntime`, and `RunnerRuntime` `PollCodeFixWork`
//! integration tests for `ou-runbook`.

use crate::server_api_operator_tests::refusal;
use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    response::IntoResponse,
    routing::post,
    Json, Router,
};
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt as _;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::{UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_jobs::PgJobQueue;
use ou_model_hooks::resource_rules::testing::{ruled, rules_for_every_new, took};
use ou_runbook::{
    generate_webhook_secret_key, sha256_hex, DefaultWorkerStepExecutor, PgRunbookServerState,
    PgRunbookStore, RegisteredRunner, Runbook, RunbookExecutionStatus, RunbookJobExecutor,
    RunbookStep, RunbookStepType, RunbookVariableRecord, RunnerCapabilitySet, RunnerConfig,
    RunnerConnectionStatus, RunnerJobOrigin, RunnerJobStatus, RunnerRuntime, ServerSecurityConfig,
    StepRunnerResolution, DATA_OBSERVABILITY_NOT_SERVED_MESSAGE, RUNBOOK_QUEUE_NAME,
};
use ou_runtime::testing::port_of_its_own;
use ou_security::{CacheRateLimitStore, RateLimitStore};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{PgQueueBackend, WorkerConfig, WorkerQueueBackend, WorkerRuntime};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::registration_key_pg_tests::{ingestion_keys, seed_ingestion_key};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What the ingestion keys of these tests are protected with.
const KEYS_SECRET: &str = "runbook-ingestion-keys-secret";

async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = router
        .clone()
        .oneshot(req.body(Body::from(body.to_string()))?)
        .await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed))
}

#[tokio::test]
async fn pg_runbook_server_state_full_lifecycle_with_auth_valkey_and_worker_runtime() -> TestResult
{
    let (_db, pool) = match ou_db_pg::testing::fresh_pool().await {
        Ok(Some(pair)) => pair,
        Ok(None) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            return Ok(());
        }
        Ok(None) => return Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into()),
        Err(err) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            eprintln!("skipping live PG test: {err}");
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };
    let pg_jobs = PgJobQueue::new(pool.clone());
    pg_jobs.ensure_schema().await?;

    let valkey_url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.is_empty() => url,
        _ if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            return Ok(());
        }
        _ => return Err("OU_TEST_VALKEY_URL is required when OU_TEST_REQUIRE_SERVICES=1".into()),
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let rate_limit_store: Arc<dyn RateLimitStore> = Arc::new(CacheRateLimitStore::new(valkey));
    let rl_prefix = format!("test-runbook-{}:", Uuid::new_v4().simple());

    // Seed Project in PostgreSQL.
    let project_id = Uuid::new_v4();
    let project_slug = format!("rb-proj-{}", &project_id.simple().to_string()[..8]);
    sqlx::query(
        r#"
        INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
        VALUES ($1, NOW(), NOW(), 1, 'Runbook Test Project', $2)
        "#,
    )
    .bind(project_id)
    .bind(&project_slug)
    .execute(&pool)
    .await?;

    // Configure AuthResolver with an unprivileged viewer and a RunbookAdmin operator.
    let viewer_id = Uuid::new_v4();
    let admin_id = Uuid::new_v4();
    let project_id_str = project_id.to_string();
    let auth = Arc::new(InMemoryAuthResolver::new("runbook-test-jwt-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id_str.clone(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let viewer_id_str = viewer_id.to_string();
    let admin_id_str = admin_id.to_string();
    auth.set_user_global_permissions(
        viewer_id_str.as_str(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id_str.clone()],
            global_permissions: vec!["User".to_owned()],
        },
    );
    auth.set_user_tenant_permissions(
        viewer_id_str.as_str(),
        &project_id_str,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadRunbook")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    auth.set_user_global_permissions(
        admin_id_str.as_str(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id_str.clone()],
            global_permissions: vec!["User".to_owned()],
        },
    );
    auth.set_user_tenant_permissions(
        admin_id_str.as_str(),
        &project_id_str,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("RunbookAdmin")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let exp = Some((Utc::now() + ChronoDuration::hours(1)).timestamp());
    let viewer_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: viewer_id.to_string(),
        session_id: Some("sess-viewer".to_owned()),
        is_master_admin: false,
        exp,
    })?;
    let admin_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: admin_id.to_string(),
        session_id: Some("sess-admin".to_owned()),
        is_master_admin: false,
        exp,
    })?;
    let viewer_auth_hdr = format!("Bearer {viewer_jwt}");
    let admin_auth_hdr = format!("Bearer {admin_jwt}");

    let security = ServerSecurityConfig {
        webhook_ip_per_minute: 2,
        webhook_runbook_per_minute: 10,
        webhook_max_active_runs: 10,
        ..ServerSecurityConfig::default()
    };

    let pg_server = PgRunbookServerState::with_options(
        pool.clone(),
        Arc::new(DefaultWorkerStepExecutor::default()),
        security,
        Some(Arc::clone(&auth) as Arc<dyn AuthResolver>),
        Some(Arc::clone(&rate_limit_store)),
        rl_prefix,
        Arc::new(LocalCacheBackend::new(64)),
    );
    let store = pg_server.store();
    let router = pg_server.router();

    // Seed Runner, RunbookVariable, ExternalMcpServer, TelemetryIngestionKey, and Runbook in PG.
    let runner_id = Uuid::new_v4();
    let runner_key = "pg-runner-secret-key-999";
    store
        .upsert_runner(&RegisteredRunner {
            id: runner_id,
            project_id: Some(project_id),
            key: runner_key.to_string(),
            is_global_runner: false,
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
            connection_status: RunnerConnectionStatus::Disconnected,
            last_alive: None,
        })
        .await?;

    let secret_value = "SUPER_SECRET_DB_TOKEN_ABC123";
    store
        .upsert_runbook_variable(&RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: None,
            name: "DB_TOKEN".to_string(),
            is_secret: true,
            value: None,
            secret_value: Some(secret_value.to_string()),
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: vec![runner_id],
        })
        .await?;

    let (_, ingest_token) = seed_ingestion_key(&pool, project_id, KEYS_SECRET).await?;
    let ingest_token = ingest_token.as_str();
    pg_server
        .server_state()
        .set_ingestion_keys(ingestion_keys(&pool, KEYS_SECRET, None));

    let webhook_secret = generate_webhook_secret_key();
    let runbook_id = Uuid::new_v4();
    store
        .upsert_runbook(&Runbook {
            id: runbook_id,
            project_id,
            name: "Restart API".to_string(),
            is_enabled: true,
            is_webhook_enabled: true,
            webhook_secret_key: Some(webhook_secret.clone()),
            steps: vec![RunbookStep {
                id: "step-bash".to_string(),
                name: "Run restart script".to_string(),
                step_type: RunbookStepType::Bash.into(),
                script: "echo token={{global.variables.DB_TOKEN}}".to_string(),
                payload: json!({}),
                runner_id: Some(runner_id),
                claim_timeout_ms: Some(60_000),
                timeout_in_ms: 30_000,
                continue_on_error: false,
                order: None,
                require_approval_before_running: false,
                require_approval: false,
            }],
            next_scheduled_run_at: None,
            schedule_interval_secs: None,
        })
        .await?;

    let proj_hdr = project_id.to_string();

    // 1. Viewer with only ReadRunbook cannot start the runbook (422 via AuthResolver).
    let (status, _) = send_json(
        &router,
        Method::POST,
        &format!("/runbook/run/{runbook_id}"),
        &[
            ("authorization", viewer_auth_hdr.as_str()),
            ("projectid", &proj_hdr),
        ],
        json!({ "inputs": { "env": "prod" } }),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // 2. RunbookAdmin starts the runbook via AuthResolver -> persists RunbookExecution in PG + enqueues on ou_jobs.
    let (status, body) = send_json(
        &router,
        Method::POST,
        &format!("/runbook/run/{runbook_id}"),
        &[
            ("authorization", admin_auth_hdr.as_str()),
            ("projectid", &proj_hdr),
        ],
        json!({ "inputs": { "env": "prod" } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "admin start failed: {body}");
    let exec_id = Uuid::parse_str(
        body["runbookExecutionId"]
            .as_str()
            .ok_or("missing runbookExecutionId")?,
    )?;
    let persisted_exec = store
        .get_execution(exec_id)
        .await?
        .ok_or("RunbookExecution not found in PostgreSQL")?;
    assert_eq!(persisted_exec.status, RunbookExecutionStatus::Scheduled);

    // 3. Wire RunbookJobExecutor into WorkerRuntime and execute the queued Runbook:Execute job.
    let queue_backend: Arc<dyn WorkerQueueBackend> = Arc::new(PgQueueBackend::new(pool.clone()));
    let probe_runner = Arc::new(InMemoryOwnerProbeRunner::new());
    let owner_dispatcher = Arc::new(OwnerNotificationDispatcher::with_default_jobs(probe_runner));
    let mut config = WorkerConfig::from_env(&EnvSource::new());
    config.worker_id = "w1".to_string();
    let worker_runtime = WorkerRuntime::new(
        config,
        Arc::clone(&queue_backend),
        Arc::new(ou_workers::execution::InMemoryCronLeaseStore::default()),
        Arc::new(ou_cache::LocalCacheBackend::new(100)),
        Arc::new(ou_workers::execution::InMemoryProcessRegistry::default()),
        Arc::new(ou_workers::execution::InMemoryRunRecorder::default()),
        owner_dispatcher,
    );
    let runbook_executor = Arc::new(RunbookJobExecutor::with_pg_store(
        pg_server.engine(),
        store.clone(),
    ));
    runbook_executor.register_on(&worker_runtime);
    assert!(worker_runtime.driven_queues().contains(&QueueName::Runbook));

    let claimed_job = pg_jobs
        .claim_next(RUNBOOK_QUEUE_NAME, "w1", Duration::from_secs(30))
        .await?
        .ok_or("expected queued Runbook:Execute job in ou_jobs")?;
    let outcome = worker_runtime
        .process_claimed_job(QueueName::Runbook, claimed_job)
        .await?;
    assert!(matches!(
        outcome,
        ou_workers::JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));

    let waiting_exec = store
        .get_execution(exec_id)
        .await?
        .ok_or("missing waiting execution in PG")?;
    // Node/Dashboard `RunbookExecutionStatus.ts` stores runner-waiting executions as `"Running"`.
    assert_eq!(waiting_exec.status, RunbookExecutionStatus::Running);
    let raw_exec_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "RunbookExecution" WHERE "_id" = $1"#)
            .bind(exec_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(raw_exec_status, "Running");
    let sent = store.latest_step_job(exec_id, "step-bash").await?;
    assert_eq!(sent.map(|job| job.status), Some(RunnerJobStatus::Pending));

    // 4. Runner heartbeat, atomic PG FOR UPDATE SKIP LOCKED claim (resolving RunbookVariable), job heartbeat, and result submission.
    let (status, _) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/heartbeat",
        &[],
        json!({
            "agentId": runner_id,
            "agentKey": runner_key,
            "agentVersion": "18.7.0",
            "hostInfo": { "os": "linux" },
            "takesCodeFixes": true,
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let runner_in_pg = store
        .get_runner(runner_id)
        .await?
        .ok_or("runner not in PG")?;
    assert_eq!(
        runner_in_pg.connection_status,
        RunnerConnectionStatus::Connected
    );

    let (status, claimed_body) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/claim-next-job",
        &[],
        json!({
            "agentId": runner_id,
            "agentKey": runner_key,
            "features": ["kubectl-script", "ssh-host-key", "mcp-proxy"],
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let claimed_job_id = Uuid::parse_str(
        claimed_body["job"]["jobId"]
            .as_str()
            .ok_or("expected claimed jobId")?,
    )?;
    assert_eq!(
        claimed_body["job"]["script"].as_str(),
        Some("echo token=SUPER_SECRET_DB_TOKEN_ABC123")
    );

    // Second claim gets null (already Claimed in PG).
    let (status, second_claim) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/claim-next-job",
        &[],
        json!({ "agentId": runner_id, "agentKey": runner_key }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(second_claim["job"].is_null());

    // Job lease heartbeat -> Running in PG.
    let (status, hb_body) = send_json(
        &router,
        Method::POST,
        &format!("/runner-ingest/job/{claimed_job_id}/heartbeat"),
        &[],
        json!({ "agentId": runner_id, "agentKey": runner_key }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(hb_body["status"], "ok");

    // Job result containing both DB secret and runner key -> server double-redacts in PG and enqueues wake job!
    let (status, res_body) = send_json(
        &router,
        Method::POST,
        &format!("/runner-ingest/job/{claimed_job_id}/result"),
        &[],
        json!({
            "agentId": runner_id,
            "agentKey": runner_key,
            "success": true,
            "exitCode": 0,
            "output": format!("leaked {secret_value} and {runner_key}"),
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(res_body["accepted"], true);

    let (pg_job_done, _) = store
        .get_job(claimed_job_id)
        .await?
        .ok_or("completed job missing from PG")?;
    assert_eq!(pg_job_done.status, RunnerJobStatus::Completed);
    let raw_job_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "RunnerJob" WHERE "_id" = $1"#)
            .bind(claimed_job_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(raw_job_status, "Succeeded");
    let stored_output = pg_job_done
        .result
        .as_ref()
        .map(|r| r.output.as_str())
        .unwrap_or_default();
    assert!(!stored_output.contains(secret_value));
    assert!(!stored_output.contains(runner_key));

    // Process wake job via WorkerRuntime -> marks RunbookExecution Completed in PostgreSQL!
    let wake_job = pg_jobs
        .claim_next(RUNBOOK_QUEUE_NAME, "w1", Duration::from_secs(30))
        .await?
        .ok_or("expected wake Runbook:Execute job in ou_jobs")?;
    let wake_outcome = worker_runtime
        .process_claimed_job(QueueName::Runbook, wake_job)
        .await?;
    assert!(matches!(
        wake_outcome,
        ou_workers::JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));
    let completed_exec = store
        .get_execution(exec_id)
        .await?
        .ok_or("completed execution missing in PG")?;
    assert_eq!(completed_exec.status, RunbookExecutionStatus::Completed);

    // 5. Webhook rate limiting backed by Valkey (limit = 2/min per IP -> 3rd gets 429).
    let webhook_path = format!("/runbook/webhook/{runbook_id}/{webhook_secret}");
    let client_ip_hdr = [("x-forwarded-for", "198.51.100.42")];
    let (s1, _) = send_json(
        &router,
        Method::POST,
        &webhook_path,
        &client_ip_hdr,
        json!({}),
    )
    .await?;
    let (s2, _) = send_json(
        &router,
        Method::POST,
        &webhook_path,
        &client_ip_hdr,
        json!({}),
    )
    .await?;
    let (s3, _) = send_json(
        &router,
        Method::POST,
        &webhook_path,
        &client_ip_hdr,
        json!({}),
    )
    .await?;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(s3, StatusCode::TOO_MANY_REQUESTS);

    // 5b. Blocked project refuses valid webhook triggers with 403 ProjectBlockedException and
    //     creates zero RunbookExecution rows, while keeping 404 anti-oracle for wrong secrets (#16607).
    let count_before_block: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "RunbookExecution" WHERE "runbookId" = $1"#,
    )
    .bind(runbook_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let fresh_ip_hdr = [("x-forwarded-for", "198.51.100.99")];
    let (blocked_status, blocked_body) = send_json(
        &router,
        Method::POST,
        &webhook_path,
        &fresh_ip_hdr,
        json!({}),
    )
    .await?;
    assert_eq!(blocked_status, StatusCode::FORBIDDEN);
    assert_eq!(
        blocked_body["message"].as_str(),
        Some("This project has been blocked. Please contact your administrator.")
    );
    let wrong_secret_path = format!(
        "/runbook/webhook/{runbook_id}/{}",
        "0".repeat(webhook_secret.len())
    );
    let (bad_key_status, _) = send_json(
        &router,
        Method::POST,
        &wrong_secret_path,
        &fresh_ip_hdr,
        json!({}),
    )
    .await?;
    assert_eq!(bad_key_status, StatusCode::NOT_FOUND);
    let count_after_block: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "RunbookExecution" WHERE "runbookId" = $1"#,
    )
    .bind(runbook_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(count_before_block, count_after_block);
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    // 6. Kubernetes AI Agent registration via TelemetryIngestionKey in PG -> persists hashed key in PG.
    let (status, k8s_reg) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/register",
        &[("x-oneuptime-token", ingest_token)],
        json!({ "clusterName": "prod-eks-pg", "agentVersion": "18.7.0" }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "k8s reg failed: {k8s_reg}");
    let k8s_agent_id = Uuid::parse_str(k8s_reg["agentId"].as_str().ok_or("missing agentId")?)?;
    let k8s_agent_key = k8s_reg["agentKey"]
        .as_str()
        .ok_or("missing agentKey")?
        .to_string();
    let k8s_in_pg = store
        .get_kubernetes_ai_agent(k8s_agent_id)
        .await?
        .ok_or("KubernetesAiAgent missing in PG")?;
    // Stored key is SHA-256 hash, never plaintext.
    assert_eq!(k8s_in_pg.key, sha256_hex(&k8s_agent_key));
    let (hb_status, _) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/heartbeat",
        &[],
        json!({ "agentId": k8s_agent_id, "agentKey": k8s_agent_key }),
    )
    .await?;
    assert_eq!(hb_status, StatusCode::OK);

    // 7. Resource AI Agent registration via TelemetryIngestionKey in PG -> persists hashed key in PG.
    let (status, res_reg) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/register",
        &[("x-oneuptime-token", ingest_token)],
        json!({
            "resourceType": "Host",
            "resourceIdentifier": "web-01.internal",
            "agentVersion": "18.7.0",
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "resource reg failed: {res_reg}");
    let res_agent_id = Uuid::parse_str(res_reg["agentId"].as_str().ok_or("missing agentId")?)?;
    let res_agent_key = res_reg["agentKey"]
        .as_str()
        .ok_or("missing agentKey")?
        .to_string();
    let res_in_pg = store
        .get_resource_ai_agent(res_agent_id)
        .await?
        .ok_or("ResourceAiAgent missing in PG")?;
    assert_eq!(res_in_pg.key, sha256_hex(&res_agent_key));
    let (disc_status, _) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/disconnect",
        &[],
        json!({ "agentId": res_agent_id, "agentKey": res_agent_key }),
    )
    .await?;
    assert_eq!(disc_status, StatusCode::OK);
    let res_after_disc = store
        .get_resource_ai_agent(res_agent_id)
        .await?
        .ok_or("ResourceAiAgent missing after disconnect")?;
    assert_eq!(
        res_after_disc.connection_status,
        RunnerConnectionStatus::Disconnected
    );

    Ok(())
}

#[derive(Default)]
struct MockCodeFixServerState {
    heartbeat_saw_takes_code_fixes: AtomicBool,
    task_served: AtomicBool,
    llm_turns: AtomicUsize,
    status_updates: Mutex<Vec<(String, String)>>,
    opened_prs: Mutex<Vec<Value>>,
    disconnected: AtomicBool,
}

#[tokio::test]
async fn runner_runtime_polls_and_executes_code_fix_task_end_to_end() -> TestResult {
    let mock_state = Arc::new(MockCodeFixServerState::default());
    let task_id = format!("task-{}", Uuid::new_v4());
    let task_id_for_pending = task_id.clone();

    // The repository the fix is made in: a real one the Runner clones and pushes to.
    let git_root = TempDir::new()?;
    let bare = git_root.path().join("app.git");
    let seed = git_root.path().join("seed");
    // The fix adds src/handler.ts; the repository has only its README.
    std::fs::create_dir_all(&seed)?;
    std::fs::write(seed.join("README.md"), "The app.\n")?;
    for (cwd, args) in [
        (git_root.path(), vec!["init", "--bare", "app.git"]),
        (
            bare.as_path(),
            vec!["symbolic-ref", "HEAD", "refs/heads/main"],
        ),
        (seed.as_path(), vec!["init"]),
        (seed.as_path(), vec!["checkout", "-b", "main"]),
        (seed.as_path(), vec!["add", "-A"]),
        (
            seed.as_path(),
            vec![
                "-c",
                "user.name=Seed",
                "-c",
                "user.email=seed@example.com",
                "commit",
                "-m",
                "initial",
            ],
        ),
        (
            seed.as_path(),
            vec!["push", bare.to_str().unwrap_or_default(), "main"],
        ),
    ] {
        let out = std::process::Command::new("git")
            .current_dir(cwd)
            .args(&args)
            .output()?;
        if !out.status.success() {
            return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
    }
    let repository_id = Uuid::new_v4().to_string();
    let repository_for_route = repository_id.clone();
    let clone_url = format!("file://{}", bare.display());

    let mock_router = Router::new()
        .route(
            "/runner-ingest/heartbeat",
            post({
                let st = Arc::clone(&mock_state);
                move |Json(body): Json<Value>| {
                    let st = Arc::clone(&st);
                    async move {
                        if body.get("takesCodeFixes").and_then(Value::as_bool) == Some(true) {
                            st.heartbeat_saw_takes_code_fixes
                                .store(true, Ordering::SeqCst);
                        }
                        Json(json!({
                            "status": "ok",
                            "capabilities": {
                                "canRunRunbooks": false,
                                "canRunCodeFixTasks": true,
                                "canRunAiCommands": false,
                            }
                        }))
                        .into_response()
                    }
                }
            }),
        )
        .route(
            "/runner-ingest/disconnect",
            post({
                let st = Arc::clone(&mock_state);
                move |Json(_): Json<Value>| {
                    let st = Arc::clone(&st);
                    async move {
                        st.disconnected.store(true, Ordering::SeqCst);
                        Json(json!({ "status": "ok" })).into_response()
                    }
                }
            }),
        )
        .route(
            "/api/ai-agent-task/get-pending-task-count",
            post(|| async {
                Json(json!({
                    "count": { "_type": "PositiveNumber", "value": 3 }
                }))
                .into_response()
            }),
        )
        .route(
            "/api/ai-agent-task/get-pending-task",
            post({
                let st = Arc::clone(&mock_state);
                move |Json(_): Json<Value>| {
                    let st = Arc::clone(&st);
                    let tid = task_id_for_pending.clone();
                    async move {
                        if !st.task_served.swap(true, Ordering::SeqCst) {
                            Json(json!({
                                "task": {
                                    "id": tid,
                                    "projectId": Uuid::new_v4().to_string(),
                                    "taskType": "FixException",
                                    "codeRepositoryId": "repo-123",
                                    "baseBranch": "main",
                                    "subjectTitle": "Fix null pointer in handler",
                                    "analysisMarkdown": "Null dereference on empty payload",
                                }
                            }))
                            .into_response()
                        } else {
                            Json(json!({ "task": null })).into_response()
                        }
                    }
                }
            }),
        )
        .route(
            "/api/ai-agent-task/update-task-status",
            post({
                let st = Arc::clone(&mock_state);
                move |Json(body): Json<Value>| {
                    let st = Arc::clone(&st);
                    async move {
                        let tid = body
                            .get("taskId")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let status = body
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        st.status_updates.lock().push((tid, status));
                        Json(json!({ "status": "ok" })).into_response()
                    }
                }
            }),
        )
        .route(
            "/api/ai-agent-data/get-exception-details",
            post(|| async {
                Json(json!({
                    "codeRepositoryId": "repo-123",
                    "baseBranch": "main",
                    "subjectTitle": "Fix null pointer in handler",
                    "analysisMarkdown": "Check for null before dereference."
                }))
                .into_response()
            }),
        )
        .route(
            "/api/ai-agent-data/llm-completion",
            post({
                let st = Arc::clone(&mock_state);
                move |Json(_): Json<Value>| {
                    let st = Arc::clone(&st);
                    async move {
                        let turn = st.llm_turns.fetch_add(1, Ordering::SeqCst);
                        if turn == 0 {
                            Json(json!({
                                "content": "Writing fix to src/handler.ts",
                                "toolCalls": [{
                                    "id": "call-1",
                                    "name": "write_file",
                                    "arguments": {
                                        "path": "src/handler.ts",
                                        "content": "export function handle(x?: string) { return x ?? ''; }\n"
                                    }
                                }]
                            }))
                            .into_response()
                        } else {
                            Json(json!({
                                "content": "Added null guard in src/handler.ts.",
                                "toolCalls": []
                            }))
                            .into_response()
                        }
                    }
                }
            }),
        )
        .route(
            "/api/ai-agent-data/get-code-repositories",
            post(move || {
                let id = repository_for_route.clone();
                async move {
                    Json(json!({ "repositories": [{
                        "id": id,
                        "organizationName": "acme",
                        "repositoryName": "app",
                        "mainBranchName": "main"
                    }] }))
                    .into_response()
                }
            }),
        )
        .route(
            "/api/ai-agent-data/get-repository-token",
            post(move || {
                let url = clone_url.clone();
                async move {
                    Json(json!({
                        "token": "ghs_runtime_test_token",
                        "repositoryUrl": url,
                        "organizationName": "acme",
                        "repositoryName": "app",
                        "serverOpensPullRequest": true
                    }))
                    .into_response()
                }
            }),
        )
        .route(
            "/api/ai-agent-data/open-pull-request",
            post({
                let st = Arc::clone(&mock_state);
                move |Json(body): Json<Value>| {
                    let st = Arc::clone(&st);
                    async move {
                        st.opened_prs.lock().push(body);
                        Json(json!({
                            "pullRequestUrl": "https://github.com/acme/app/pull/42"
                        }))
                        .into_response()
                    }
                }
            }),
        );

    let mock_listener = TcpListener::bind("127.0.0.1:0").await?;
    let mock_addr = mock_listener.local_addr()?;
    let mock_handle = tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_router).await;
    });

    let metrics_port = port_of_its_own()?;
    let temp_dir = TempDir::new()?;
    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", format!("http://{mock_addr}"));
    env.set("ONEUPTIME_RUNNER_ID", Uuid::new_v4().to_string());
    env.set("ONEUPTIME_RUNNER_KEY", "code-fix-runner-secret-key");
    env.set("ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS", "5000");
    env.set("ONEUPTIME_RUNNER_POLL_INTERVAL_MS", "5000");
    env.set("PORT", metrics_port.to_string());
    env.set("TMPDIR", temp_dir.path().to_string_lossy().to_string());

    let cfg = RunnerConfig::from_env(&env)?;
    assert!(cfg.takes_code_fixes());
    let runtime =
        RunnerRuntime::from_config(cfg)?.with_code_fix_poll_interval(Duration::from_millis(50));
    let metrics = runtime.metrics();
    assert!(metrics.code_fix_client.is_some());

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let runner_handle = tokio::spawn(runtime.run_until(shutdown_rx));

    // Wait for heartbeat + code-fix poll + clone, agent, push and pull request + Completed
    // report, and for the runner loop to increment `completed_jobs` after reporting it:
    // a second on an idle machine, minutes on a loaded one, and short of nextest's
    // five-minute limit, so that a run that never completes says so here.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(240);
    loop {
        let completed = mock_state
            .status_updates
            .lock()
            .iter()
            .any(|(id, status)| id == &task_id && status == "Completed");
        if completed && metrics.completed_jobs.load(Ordering::Relaxed) >= 1 {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(
                "timed out waiting for RunnerRuntime PollCodeFixWork to complete task".into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    assert!(mock_state
        .heartbeat_saw_takes_code_fixes
        .load(Ordering::SeqCst));
    let statuses = mock_state.status_updates.lock().clone();
    assert!(statuses.contains(&(task_id.clone(), "InProgress".to_string())));
    assert!(statuses.contains(&(task_id.clone(), "Completed".to_string())));
    {
        let opened = mock_state.opened_prs.lock();
        assert_eq!(opened.len(), 1);
        // Asked for only once the fix was pushed, from Node's branch for the task.
        let head = format!("oneuptime-fix-exception-{}", &task_id[..8]);
        assert_eq!(opened[0]["headBranch"], json!(head));
        assert_eq!(opened[0]["codeRepositoryId"], json!(repository_id));
        let pushed = std::process::Command::new("git")
            .current_dir(&bare)
            .args(["show", &format!("{head}:src/handler.ts")])
            .output()?;
        assert!(String::from_utf8_lossy(&pushed.stdout).contains("x ?? ''"));
    }
    assert!(metrics.completed_jobs.load(Ordering::Relaxed) >= 1);

    // Verify KEDA `/metrics/queue-size` queries the wired `code_fix_client`.
    let q_resp: Value = reqwest::get(format!(
        "http://127.0.0.1:{metrics_port}/metrics/queue-size"
    ))
    .await?
    .json()
    .await?;
    assert_eq!(q_resp["queueSize"], 3);

    // Clean shutdown, in time however loaded the machine is.
    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(30), runner_handle).await?;
    assert!(mock_state.disconnected.load(Ordering::SeqCst));
    mock_handle.abort();

    // Ensure `Utc::now` is used/valid and temp dir cleans up cleanly.
    assert!(Utc::now().timestamp() > 0);
    Ok(())
}

#[tokio::test]
async fn pg_runbook_decrypts_encrypted_global_runner_key_on_heartbeat() -> TestResult {
    let (_db, pool) = match ou_db_pg::testing::fresh_pool().await {
        Ok(Some(pair)) => pair,
        Ok(None) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            return Ok(());
        }
        Ok(None) => return Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into()),
        Err(_err) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };

    let encryption_secret = "helm-test-global-runner-encryption-secret";
    let runner_id = Uuid::from_u128(2);
    let raw_key = "global-runner-raw-secret-key-1234567890";
    let encrypted_key = ou_crypto::encrypt(raw_key, encryption_secret);
    assert!(encrypted_key.starts_with("U2FsdGVkX1"));

    // Seed a bundled Global Runner row with an encrypted key exactly as `ou-setup` does.
    sqlx::query(
        r#"
        INSERT INTO "Runner" (
            "_id", "createdAt", "updatedAt", "version", "name", "slug",
            "key", "isGlobalRunner", "canRunRunbooks", "canRunCodeFixes", "canRunAiCommands"
        )
        VALUES ($1, NOW(), NOW(), 1, 'Global Runner', 'global-runner', $2, TRUE, TRUE, TRUE, FALSE)
        "#,
    )
    .bind(runner_id)
    .bind(&encrypted_key)
    .execute(&pool)
    .await?;

    // A master admin raised the global Runner's log level, as Node keeps it.
    let raised_log_levels = Arc::new(LocalCacheBackend::new(64));
    let now = Utc::now();
    let raise = ou_runtime::log_level::RaisedLogLevel::new(
        "runner",
        "DEBUG",
        now,
        30,
        Some(Uuid::new_v4().to_string()),
    );
    raised_log_levels
        .set(
            "log-level-runner",
            serde_json::to_string(&raise)?,
            Duration::from_secs(30 * 60),
        )
        .await?;
    let store =
        Arc::new(PgRunbookStore::new(pool).with_encryption_secrets(encryption_secret, None));
    let state = PgRunbookServerState::with_store(
        store,
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        "runbook:",
        raised_log_levels,
    );
    let router = state.router();

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/heartbeat",
        &[],
        json!({
            "agentId": runner_id.to_string(),
            "agentKey": raw_key,
            "agentVersion": "1.0.0",
            "takesCodeFixes": true,
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "heartbeat body: {body}");
    assert_eq!(body["isGlobalRunner"], json!(true));
    // The answer carries the raise as Node's `answerFor` does: who raised it stays here.
    assert_eq!(body["raisedLogLevel"], raise.answer());
    assert_eq!(body["raisedLogLevel"]["raisedByUserId"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn pg_runbook_store_encrypts_and_decrypts_webhook_secret_key() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let encryption_secret = "test-runbook-webhook-encryption-secret";
    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Webhook Proj', $1) RETURNING _id"#,
    )
    .bind(format!("webhook-proj-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    let runbook_id = Uuid::new_v4();
    let raw_key = ou_runbook::generate_webhook_secret_key();
    let encrypted_key = ou_crypto::encrypt(&raw_key, encryption_secret);
    assert!(encrypted_key.starts_with("U2FsdGVkX1"));

    // Seed a runbook with PgService-style SaltedAES ciphertext in webhookSecretKey.
    sqlx::query(
        r#"INSERT INTO "Runbook" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "name", "slug", "isEnabled", "isWebhookEnabled", "webhookSecretKey", "steps"
           ) VALUES ($1, NOW(), NOW(), 1, $2, 'Webhook Runbook', $3, TRUE, TRUE, $4, $5)"#,
    )
    .bind(runbook_id)
    .bind(project_id)
    .bind(format!("webhook-rb-{}", runbook_id.simple()))
    .bind(&encrypted_key)
    .bind(json!([{
        "id": "step-1",
        "name": "Manual check",
        "stepType": "Manual",
        "order": 1,
        "instructions": "Verify disk usage"
    }]))
    .execute(&pool)
    .await?;

    let store = Arc::new(
        PgRunbookStore::new(pool.clone()).with_encryption_secrets(encryption_secret, None),
    );

    // get_runbook decrypts ciphertext back to the raw 43-char key.
    let loaded = store
        .get_runbook(runbook_id)
        .await?
        .ok_or("expected seeded runbook")?;
    assert_eq!(loaded.webhook_secret_key.as_deref(), Some(raw_key.as_str()));

    // update_webhook_secret stores ciphertext at rest and round-trips through get_runbook.
    let rotated = ou_runbook::generate_webhook_secret_key();
    assert!(
        store
            .update_webhook_secret(runbook_id, project_id, &rotated)
            .await?
    );
    let stored_raw: String =
        sqlx::query_scalar(r#"SELECT "webhookSecretKey" FROM "Runbook" WHERE "_id" = $1"#)
            .bind(runbook_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        stored_raw.starts_with("U2FsdGVkX1"),
        "expected encrypted webhookSecretKey in Postgres, got {stored_raw}"
    );
    let reloaded = store
        .get_runbook(runbook_id)
        .await?
        .ok_or("expected reloaded runbook")?;
    assert_eq!(
        reloaded.webhook_secret_key.as_deref(),
        Some(rotated.as_str())
    );
    Ok(())
}

/// An agent registers only with a project-wide server ingestion key (`TelemetryIngest`): a
/// browser key, which stands in public web pages, a mobile key and a key pinned to one service are
/// refused in Node's words, on each of the three registration routes, and register nothing.
#[tokio::test]
async fn agents_register_only_with_an_unpinned_server_ingestion_key() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, NOW(), NOW(), 1, 'Key Types', $2)"#,
    )
    .bind(project_id)
    .bind(format!("key-types-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let store = Arc::new(PgRunbookStore::new(pool.clone()));
    let server = PgRunbookServerState::with_store(
        store,
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        "runbook-key-types:",
        Arc::new(LocalCacheBackend::new(64)),
    );
    server
        .server_state()
        .set_ingestion_keys(ingestion_keys(&pool, KEYS_SECRET, None));
    let router = server.router();
    let mut keys = Vec::new();
    for (key_type, pinned) in [
        ("Browser", None),
        ("Mobile", None),
        ("Server", Some("checkout-api")),
        ("Server", None),
    ] {
        let (id, key) = seed_ingestion_key(&pool, project_id, KEYS_SECRET).await?;
        sqlx::query(
            r#"UPDATE "TelemetryIngestionKey" SET "keyType" = $2, "pinnedServiceName" = $3
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(key_type)
        .bind(pinned)
        .execute(&pool)
        .await?;
        keys.push(key);
    }
    let routes = [
        (
            "/kubernetes-ai-agent-ingest/register",
            json!({ "clusterName": "key-types-prod" }),
            "Kubernetes AI agent registration",
            "a Kubernetes cluster",
        ),
        (
            "/resource-ai-agent-ingest/register",
            json!({ "resourceType": "Host", "resourceIdentifier": "key-types-01.internal" }),
            "infrastructure AI agent registration",
            "your infrastructure",
        ),
        (
            "/host-ai-agent-ingest/register",
            json!({ "hostName": "key-types-host" }),
            "infrastructure AI agent registration",
            "your infrastructure",
        ),
        (
            "/runner-ingest/register-kubernetes-agent",
            json!({ "clusterName": "key-types-runner" }),
            "Kubernetes agent Runner registration",
            "a Kubernetes cluster",
        ),
    ];
    for (route, body, surface, reach) in &routes {
        let refusals = [
            format!("A browser ingestion key cannot be used for {surface}. Use a server ingestion key."),
            format!("A mobile ingestion key cannot be used for {surface}: it sends only a mobile app's OTLP traces, logs and metrics over HTTP, and its session replays. Use a server ingestion key here."),
            format!("This telemetry ingestion key is pinned to a single service, so it cannot be used for {surface}: that grants access to {reach}, not to one service's telemetry."),
        ];
        for (key, refusal) in keys.iter().zip(refusals.iter()) {
            let (status, answer) = send_json(
                &router,
                Method::POST,
                route,
                &[("x-oneuptime-token", key.as_str())],
                body.clone(),
            )
            .await?;
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{route}: {answer}"
            );
            let message = answer["message"].as_str().unwrap_or_default();
            assert!(message.starts_with(refusal.as_str()), "{route}: {message}");
        }
    }
    for table in ["KubernetesAiAgent", "ResourceAiAgent", "Runner"] {
        let registered: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "{table}" WHERE "projectId" = $1"#
        )))
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(registered, 0, "{table}: a refused key registers nothing");
    }
    // The project's unpinned server key registers each agent.
    for (route, body, _, _) in &routes {
        let (status, answer) = send_json(
            &router,
            Method::POST,
            route,
            &[("x-oneuptime-token", keys[3].as_str())],
            body.clone(),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{route}: {answer}");
    }
    Ok(())
}

/// A project and a server ingestion key of it, `limit` requests a minute set on the key or none:
/// the project's id and the key.
async fn project_with_key(
    pool: &sqlx::PgPool,
    limit: Option<i32>,
) -> Result<(Uuid, String), Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, NOW(), NOW(), 1, 'Agent Caps', $2)"#,
    )
    .bind(project_id)
    .bind(format!("agent-caps-{}", project_id.simple()))
    .execute(pool)
    .await?;
    let (id, key) = seed_ingestion_key(pool, project_id, KEYS_SECRET).await?;
    sqlx::query(
        r#"UPDATE "TelemetryIngestionKey" SET "requestsPerMinuteLimit" = $2 WHERE "_id" = $1"#,
    )
    .bind(id)
    .bind(limit)
    .execute(pool)
    .await?;
    Ok((project_id, key))
}

/// `count` Kubernetes AI agents of the project, each of a cluster of its own, made `age` ago.
async fn seed_kubernetes_ai_agents(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    count: i32,
    age: ChronoDuration,
) -> Result<(), Box<dyn std::error::Error>> {
    let tag = Uuid::new_v4().simple().to_string();
    sqlx::query(
        r#"WITH clusters AS (
             INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "clusterIdentifier", "slug")
             SELECT gen_random_uuid(), 1, $1, 'seeded-' || $3 || '-' || n, 'seeded-' || $3 || '-' || n,
                    'seeded-' || $3 || '-' || n
             FROM generate_series(1, $2) AS n
             RETURNING "_id"
           )
           INSERT INTO "KubernetesAiAgent" ("_id", "createdAt", "updatedAt", "version", "projectId", "kubernetesClusterId", "connectionStatus")
           SELECT gen_random_uuid(), $4, $4, 1, $1, "_id", 'disconnected' FROM clusters"#,
    )
    .bind(project_id)
    .bind(count)
    .bind(&tag)
    .bind(Utc::now() - age)
    .execute(pool)
    .await?;
    Ok(())
}

async fn live_agents(
    pool: &sqlx::PgPool,
    table: &str,
    project_id: Uuid,
) -> Result<i64, Box<dyn std::error::Error>> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COUNT(*) FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#
    )))
    .bind(project_id)
    .fetch_one(pool)
    .await?)
}

/// A registration is held to what an ingestion key may create (`TelemetryIngest`,
/// `assertAgentMayBeCreated`, `assertLegacyRunnerIsNotOnline`): a key makes only its requests a
/// minute to the registration routes - 429 past them, and nothing is made; a project holds at
/// most 250 Kubernetes AI agents and 250 resource AI agents and gets at most 30 new ones an hour -
/// 403 `agent_cap_reached` in Node's words, and nothing is made - its resource agents silent for
/// seven days making room first; and a cluster's AI agent waits while the cluster's previous
/// in-cluster Runner is online - 403 `legacy_runner_online`, to retry in 20 seconds.
#[tokio::test]
async fn agent_registrations_are_held_to_what_an_ingestion_key_may_create() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = Arc::new(PgRunbookStore::new(pool.clone()));
    let server = PgRunbookServerState::with_store(
        store,
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        "runbook-agent-caps:",
        Arc::new(LocalCacheBackend::new(64)),
    );
    server
        .server_state()
        .set_ingestion_keys(ingestion_keys(&pool, KEYS_SECRET, None));
    let router = server.router();
    let register = |key: String, route: &'static str, body: Value| {
        let router = router.clone();
        async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri(route)
                .header("content-type", "application/json")
                .header("x-oneuptime-token", key)
                .body(Body::from(body.to_string()))?;
            let resp = router.oneshot(req).await?;
            let status = resp.status();
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok())
                .map(ToString::to_string);
            let bytes = resp.into_body().collect().await?.to_bytes();
            let answer: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Ok::<_, Box<dyn std::error::Error>>((status, answer, retry_after))
        }
    };
    let cluster = |name: &str| json!({ "clusterName": name });
    const K8S: &str = "/kubernetes-ai-agent-ingest/register";
    const RESOURCE: &str = "/resource-ai-agent-ingest/register";

    // A key that may make two requests a minute makes two registrations, and no third.
    let (limited, key) = project_with_key(&pool, Some(2)).await?;
    for name in ["rate-1", "rate-2"] {
        let (status, answer, _) = register(key.clone(), K8S, cluster(name)).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let (status, answer, retry_after) = register(key.clone(), K8S, cluster("rate-3")).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{answer}");
    assert_eq!(
        answer["message"],
        "Too many telemetry requests for this ingestion key. Please retry later."
    );
    assert!(retry_after.is_some_and(|secs| secs
        .parse::<u64>()
        .is_ok_and(|secs| (1..=60).contains(&secs))));
    assert_eq!(live_agents(&pool, "KubernetesAiAgent", limited).await?, 2);

    // Thirty Kubernetes AI agents made this hour: the thirty-first waits for a later hour.
    let (capped, key) = project_with_key(&pool, None).await?;
    seed_kubernetes_ai_agents(&pool, capped, 30, ChronoDuration::minutes(5)).await?;
    let (status, answer, _) = register(key.clone(), K8S, cluster("new-cluster")).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["reason"], "agent_cap_reached");
    assert_eq!(
        answer["message"],
        "30 Kubernetes AI agents connected to this project in the last hour, which is its limit (30). The agent connects on a later retry."
    );
    // Made earlier, they count toward the 250 a project holds.
    sqlx::query(r#"UPDATE "KubernetesAiAgent" SET "createdAt" = NOW() - INTERVAL '2 hours' WHERE "projectId" = $1"#)
        .bind(capped)
        .execute(&pool)
        .await?;
    seed_kubernetes_ai_agents(&pool, capped, 220, ChronoDuration::hours(3)).await?;
    let (status, answer, _) = register(key.clone(), K8S, cluster("new-cluster")).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["reason"], "agent_cap_reached");
    assert_eq!(
        answer["message"],
        "This project already has 250 Kubernetes AI agents, which is its limit (250). Delete the clusters you no longer use under Kubernetes; the agent then connects on its next retry."
    );
    assert_eq!(live_agents(&pool, "KubernetesAiAgent", capped).await?, 250);

    // 250 resource AI agents heard from lately: no room. Ten silent for eight days make room.
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" ("_id", "createdAt", "updatedAt", "version", "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt")
           SELECT gen_random_uuid(), NOW() - INTERVAL '2 hours', NOW(), 1, $1, 'Host', gen_random_uuid(), 'seeded-' || n, 'connected', NOW()
           FROM generate_series(1, 250) AS n"#,
    )
    .bind(capped)
    .execute(&pool)
    .await?;
    let host = json!({ "resourceType": "Host", "resourceIdentifier": "new-host.internal" });
    let (status, answer, _) = register(key.clone(), RESOURCE, host.clone()).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["reason"], "agent_cap_reached");
    assert_eq!(
        answer["message"],
        "This project already has 250 resource AI agents, which is its limit (250). An agent not heard from in 7 days makes room for a new one; to make room now, delete the resources you no longer use in OneUptime. The agent connects on its next retry."
    );
    assert_eq!(live_agents(&pool, "ResourceAiAgent", capped).await?, 250);
    sqlx::query(
        r#"UPDATE "ResourceAiAgent" SET "lastAliveAt" = NOW() - INTERVAL '8 days'
           WHERE "_id" IN (SELECT "_id" FROM "ResourceAiAgent" WHERE "projectId" = $1 ORDER BY "resourceIdentifier" LIMIT 10)"#,
    )
    .bind(capped)
    .execute(&pool)
    .await?;
    let (status, answer, _) = register(key.clone(), RESOURCE, host).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(live_agents(&pool, "ResourceAiAgent", capped).await?, 241);
    let silent_left: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ResourceAiAgent" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "lastAliveAt" < NOW() - INTERVAL '7 days'"#,
    )
    .bind(capped)
    .fetch_one(&pool)
    .await?;
    assert_eq!(silent_left, 0);

    // A cluster whose previous in-cluster Runner is online: its AI agent waits for it.
    let (legacy, key) = project_with_key(&pool, None).await?;
    let runner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "key", "lastAlive", "connectionStatus")
           VALUES ($1, NOW(), NOW(), 1, $2, 'kubernetes-agent/legacy-prod', $3, 'k-legacy', NOW(), 'connected')"#,
    )
    .bind(runner_id)
    .bind(legacy)
    .bind(format!("legacy-{}", runner_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "clusterIdentifier", "slug", "aiAccessRunnerId")
           VALUES (gen_random_uuid(), 1, $1, 'legacy-prod', 'legacy-prod', $2, $3)"#,
    )
    .bind(legacy)
    .bind(format!("legacy-prod-{}", runner_id.simple()))
    .bind(runner_id)
    .execute(&pool)
    .await?;
    let (status, answer, retry_after) = register(key.clone(), K8S, cluster("legacy-prod")).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["reason"], "legacy_runner_online");
    assert_eq!(answer["retryAfterSeconds"], 20);
    assert_eq!(retry_after.as_deref(), Some("20"));
    assert_eq!(
        answer["message"],
        "The previous in-cluster Runner of cluster \"legacy-prod\" is still online. This is normal for a few seconds during a helm upgrade, and the agent retries on its own. If it lasts, remove the old ai-runner pod."
    );
    assert_eq!(live_agents(&pool, "KubernetesAiAgent", legacy).await?, 0);
    // Signed off on its helm upgrade, it leaves the cluster to the agent.
    sqlx::query(r#"UPDATE "Runner" SET "connectionStatus" = 'disconnected' WHERE "_id" = $1"#)
        .bind(runner_id)
        .execute(&pool)
        .await?;
    let (status, answer, _) = register(key, K8S, cluster("legacy-prod")).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(live_agents(&pool, "KubernetesAiAgent", legacy).await?, 1);
    Ok(())
}

/// A step that picks another project's Runner is refused at dispatch, and a Runner of one project
/// never claims a job of another: a project's steps run only on its own Runners or a global one.
/// One that has a project is that project's, also when it is marked as a global one.
#[tokio::test]
async fn a_step_runs_only_on_its_own_projects_runner_at_dispatch_and_at_claim() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgRunbookStore::new(pool.clone());
    let mut projects = Vec::new();
    for name in ["Runner Owner", "Other Project"] {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug) VALUES (1, $1, $2) RETURNING _id"#,
        )
        .bind(name)
        .bind(format!("own-runner-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await?;
        projects.push(id);
    }
    let (owner, other) = (projects[0], projects[1]);
    for is_marked_global in [false, true] {
        let runner_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Runner" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "canRunRunbooks")
               VALUES ($1, NOW(), NOW(), 1, $2, 'Owner Runner', $3, $3, $4, TRUE)"#,
        )
        .bind(runner_id)
        .bind(owner)
        .bind(format!("owner-{}", runner_id.simple()))
        .bind(is_marked_global)
        .execute(&pool)
        .await?;

        // Dispatch: the other project's step that picks this Runner is refused, and so is one
        // that waits for a global Runner, as there is none.
        let refused = store
            .resolve_step_runner_choice(other, RunbookStepType::Bash, Some(runner_id), false)
            .await?;
        assert!(
            matches!(&refused, StepRunnerResolution::Refused(msg) if msg.contains("picked a Runner that is not one of this project's Runners")),
            "marked global: {is_marked_global}: {refused:?}"
        );
        let refused = store
            .resolve_step_runner_choice(other, RunbookStepType::JavaScript, None, true)
            .await?;
        assert!(
            matches!(&refused, StepRunnerResolution::Refused(_)),
            "marked global: {is_marked_global}: {refused:?}"
        );
        assert_eq!(
            store
                .resolve_step_runner_choice(owner, RunbookStepType::Bash, Some(runner_id), false)
                .await?,
            StepRunnerResolution::Custom(runner_id)
        );

        // Claim: a job of the other project is never handed to it, aimed at this Runner or at a
        // global one.
        let job = |project_id: Uuid, is_for_global: bool| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, Uuid>(
                    r#"INSERT INTO "RunnerJob" (
                         "_id", "createdAt", "updatedAt", "version", "projectId", "targetAgentId",
                         "runsOnGlobalRunner", "origin", "stepId", "stepType", "status", "script",
                         "payload", "timeoutInMs", "claimDeadlineAt"
                       )
                       VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, 'Runbook', 's1', 'Bash', 'Pending', 'id', '{}'::jsonb, 30000, $5)
                       RETURNING "_id""#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind((!is_for_global).then_some(runner_id))
                .bind(is_for_global)
                .bind(Utc::now() + ChronoDuration::seconds(300))
                .fetch_one(&pool)
                .await
            }
        };
        for is_for_global in [false, true] {
            job(other, is_for_global).await?;
        }
        let runner = store.get_runner(runner_id).await?.ok_or("no Runner")?;
        let claim = || {
            store.claim_next_runner_job(
                runner.id,
                runner.project_id,
                runner.is_global_runner,
                &[RunnerJobOrigin::Runbook],
                &[RunbookStepType::Bash],
                Utc::now(),
            )
        };
        let claimed = claim().await?.map(|claimed| claimed.job_id);
        assert_eq!(claimed, None, "marked global: {is_marked_global}");
        let own_job = job(owner, false).await?;
        let claimed = claim().await?.map(|claimed| claimed.job_id);
        assert_eq!(claimed, Some(own_job), "marked global: {is_marked_global}");
    }
    Ok(())
}

#[tokio::test]
async fn a_cluster_a_runner_names_first_is_added_once_and_told_on_its_feed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgRunbookStore::new(pool.clone());
    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Clusters', $1) RETURNING _id"#,
    )
    .bind(format!("clusters-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    let id = store
        .ensure_kubernetes_cluster(project_id, "prod-eu")
        .await?;
    assert_eq!(
        store
            .ensure_kubernetes_cluster(project_id, "prod-eu")
            .await?,
        id
    );
    // Its Runner names it: that is no sign of its telemetry, so its page says how to connect it.
    let clusters: Vec<(String, bool, bool)> = sqlx::query_as(
        r#"SELECT "name", "otelCollectorStatus" IS NOT DISTINCT FROM 'connected', "lastSeenAt" IS NOT NULL
           FROM "KubernetesCluster" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(clusters, [("prod-eu".to_string(), false, false)]);
    // Its feed says how it came, once, as Node's `KubernetesClusterService` wrote it when an
    // agent's registration made one.
    let told: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "kubernetesClusterFeedEventType", "feedInfoInMarkdown" FROM "KubernetesClusterFeed" WHERE "kubernetesClusterId" = $1"#,
    )
    .bind(id)
    .fetch_all(&pool)
    .await?;
    let first = told
        .first()
        .map(|(kind, line)| (kind.as_str(), line.as_str()));
    assert!(
        told.len() == 1
            && first.is_some_and(|(kind, line)| kind == "KubernetesClusterCreated"
                && line.starts_with("🤖 [Kubernetes Cluster prod-eu](")
                && line.ends_with(&format!("/kubernetes/{id}) was created automatically by OneUptime the first time telemetry for it arrived."))),
        "{told:?}"
    );
    Ok(())
}

/// A cluster a runner names first takes its project's label and owner rules as it is made, as
/// `KubernetesClusterService.onCreateSuccess` applied them (#14664).
#[tokio::test]
async fn a_cluster_a_runner_names_first_takes_its_projects_rules() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgRunbookStore::new(pool.clone());
    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Clusters', $1) RETURNING _id"#,
    )
    .bind(format!("clusters-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let rules = rules_for_every_new(&pool, &project_id.to_string(), "KubernetesCluster").await?;

    let id = store
        .ensure_kubernetes_cluster(project_id, "prod-eu")
        .await?;

    assert_eq!(
        ruled(&pool, "KubernetesCluster", &id.to_string()).await?,
        took(&rules)
    );
    Ok(())
}

#[tokio::test]
async fn pg_runbook_resolve_step_runner_honours_use_global_runners_and_project_default(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgRunbookStore::new(pool.clone());

    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug, "useGlobalRunners") VALUES (1, 'Global Runner Test', $1, TRUE) RETURNING _id"#,
    )
    .bind(format!("gr-test-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    // Without any Runner at all, JavaScript step is refused with no global Runner message.
    let no_global = store
        .resolve_step_runner_choice(project_id, RunbookStepType::JavaScript, None, false)
        .await?;
    assert!(
        matches!(no_global, StepRunnerResolution::Refused(ref msg) if msg.contains("no global Runner")),
        "expected no-global refusal, got {no_global:?}"
    );

    // Seed a global Runner capable of running runbooks.
    let global_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "createdAt", "updatedAt", "version", "name", "slug", "key", "isGlobalRunner", "canRunRunbooks")
           VALUES ($1, NOW(), NOW(), 1, 'Global Runner', $2, 'k-global', TRUE, TRUE)"#,
    )
    .bind(global_id)
    .bind(format!("global-{}", global_id.simple()))
    .execute(&pool)
    .await?;

    // With useGlobalRunners = TRUE, JavaScript resolves to Global while Bash is refused.
    assert_eq!(
        store
            .resolve_step_runner_choice(project_id, RunbookStepType::JavaScript, None, false)
            .await?,
        StepRunnerResolution::Global
    );
    let bash_refused = store
        .resolve_step_runner_choice(project_id, RunbookStepType::Bash, None, false)
        .await?;
    assert!(
        matches!(bash_refused, StepRunnerResolution::Refused(ref msg) if msg.contains("global Runners run JavaScript steps only")),
        "expected bash refusal, got {bash_refused:?}"
    );

    // Turning Project.useGlobalRunners OFF refuses JavaScript steps with no Runner.
    sqlx::query(r#"UPDATE "Project" SET "useGlobalRunners" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let disabled = store
        .resolve_step_runner_choice(project_id, RunbookStepType::JavaScript, None, false)
        .await?;
    assert!(
        matches!(disabled, StepRunnerResolution::Refused(ref msg) if msg.contains("does not use global Runners")),
        "expected useGlobalRunners refusal, got {disabled:?}"
    );

    // Adding a project default Runner lets both JavaScript and Bash run on it even with useGlobalRunners = FALSE.
    let default_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunRunbooks")
           VALUES ($1, NOW(), NOW(), 1, $2, 'Project Default', $3, 'k-def', FALSE, TRUE, TRUE)"#,
    )
    .bind(default_id)
    .bind(project_id)
    .bind(format!("default-{}", default_id.simple()))
    .execute(&pool)
    .await?;
    assert_eq!(
        store
            .resolve_step_runner_choice(project_id, RunbookStepType::JavaScript, None, false)
            .await?,
        StepRunnerResolution::Custom(default_id)
    );
    assert_eq!(
        store
            .resolve_step_runner_choice(project_id, RunbookStepType::Bash, None, false)
            .await?,
        StepRunnerResolution::Custom(default_id)
    );
    Ok(())
}

#[tokio::test]
async fn live_pg_encrypted_ingest_keys_ouca_keys_claim_guards_and_data_observability() -> TestResult
{
    let (_db, pool) = match ou_db_pg::testing::fresh_pool().await {
        Ok(Some(pair)) => pair,
        Ok(None) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            return Ok(());
        }
        Ok(None) => return Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into()),
        Err(err) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            eprintln!("skipping live PG test: {err}");
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };

    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    for pid in [project_id, other_project_id] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
               VALUES ($1, NOW(), NOW(), 1, 'W3 Project', $2)"#,
        )
        .bind(pid)
        .bind(format!("w3-{}", pid.simple()))
        .execute(&pool)
        .await?;
    }

    let current_secret = "w3-current-encryption-secret-0123456789";
    let previous_secret = "w3-previous-encryption-secret-9876543210";
    let store = Arc::new(
        PgRunbookStore::new(pool.clone())
            .with_encryption_secrets(current_secret, Some(previous_secret.to_string())),
    );
    let server = PgRunbookServerState::with_store(
        store.clone(),
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        "runbook-w3:",
        Arc::new(LocalCacheBackend::new(64)),
    );
    server.server_state().set_ingestion_keys(ingestion_keys(
        &pool,
        current_secret,
        Some(previous_secret),
    ));
    let router = server.router();

    // 1. A TelemetryIngestionKey still protected with previous_secret authenticates across all 3
    //    AI agent registration routes.
    let (_, raw_ingest_key) = seed_ingestion_key(&pool, project_id, previous_secret).await?;

    let (st_k8s, k8s_reg) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/register",
        &[("x-oneuptime-token", &raw_ingest_key)],
        json!({ "clusterName": "pg-eks-prod" }),
    )
    .await?;
    assert_eq!(st_k8s, StatusCode::OK, "k8s reg failed: {k8s_reg}");
    let k8s_agent_id = Uuid::parse_str(k8s_reg["agentId"].as_str().ok_or("no agentId")?)?;
    let k8s_agent_key = k8s_reg["agentKey"].as_str().ok_or("no key")?.to_string();
    let k8s_cluster_uuid =
        Uuid::parse_str(k8s_reg["clusterId"].as_str().ok_or("no clusterId UUID")?)?;

    // Verify Postgres-first + 40s silent takeover even when in-memory cache still holds fresh timestamp:
    // the agent answered nothing since another one was refused its place.
    sqlx::query(
        r#"UPDATE "KubernetesAiAgent"
           SET "lastAliveAt" = NOW() - INTERVAL '60 seconds',
               "lastRefusedRegistrationAt" = NOW() - INTERVAL '45 seconds',
               "lastRefusedRegistrationReason" = 'previous_instance_online'
           WHERE "_id" = $1"#,
    )
    .bind(k8s_agent_id)
    .execute(&pool)
    .await?;
    let (st_takeover, k8s_takeover) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/register",
        &[("x-oneuptime-token", &raw_ingest_key)],
        json!({ "clusterName": "pg-eks-prod" }),
    )
    .await?;
    assert_eq!(
        st_takeover,
        StatusCode::OK,
        "40s silent takeover failed: {k8s_takeover}"
    );
    assert_eq!(k8s_takeover["agentId"], json!(k8s_agent_id));
    let k8s_agent_key_2 = k8s_takeover["agentKey"]
        .as_str()
        .ok_or("no rotated key")?
        .to_string();
    assert_ne!(k8s_agent_key_2, k8s_agent_key);

    // 2. `ouca_` CloudAccount key with pending -> current promotion in Postgres.
    let cloud_account_id = Uuid::new_v4();
    let ouca_key = format!("ouca_{}_{}", cloud_account_id, "b".repeat(64));
    let ouca_hash = sha256_hex(&ouca_key);
    sqlx::query(
        r#"INSERT INTO "CloudAccount"
             ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "provider", "accountId", "aiAgentKeys")
           VALUES ($1, NOW(), NOW(), 1, $2, 'Prod AWS', 'AWS', '123456789012', $3)"#,
    )
    .bind(cloud_account_id)
    .bind(project_id)
    .bind(json!({
        "current": null,
        "pending": [{ "hash": ouca_hash, "madeAt": Utc::now().to_rfc3339() }],
        "isOwnKeyRequired": false
    }))
    .execute(&pool)
    .await?;

    let (st_cloud, cloud_reg) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/register",
        &[("x-oneuptime-token", &ouca_key)],
        json!({ "resourceType": "AwsAccount", "resourceIdentifier": "123456789012" }),
    )
    .await?;
    assert_eq!(st_cloud, StatusCode::OK, "ouca reg failed: {cloud_reg}");
    assert_eq!(cloud_reg["resourceId"], json!(cloud_account_id));

    let keys_after: Value =
        sqlx::query_scalar(r#"SELECT "aiAgentKeys" FROM "CloudAccount" WHERE "_id" = $1"#)
            .bind(cloud_account_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(keys_after["isOwnKeyRequired"], json!(true));
    assert_eq!(keys_after["current"]["hash"], json!(ouca_hash));

    // Also verify `/host-ai-agent-ingest/register` accepts encrypted telemetry ingestion key.
    let (st_host, host_reg) = send_json(
        &router,
        Method::POST,
        "/host-ai-agent-ingest/register",
        &[("x-oneuptime-token", &raw_ingest_key)],
        json!({ "hostName": "pg-host-01" }),
    )
    .await?;
    assert_eq!(st_host, StatusCode::OK, "host reg failed: {host_reg}");
    assert!(Uuid::parse_str(host_reg["resourceId"].as_str().ok_or("no resourceId")?).is_ok());

    // 3. Job claim SQL guards: expired claimDeadlineAt, cross-project, and Runbook origin are NEVER claimed by K8s AI agent.
    let insert_k8s_job = |job_id: Uuid,
                          pid: Uuid,
                          origin: &'static str,
                          deadline_offset_secs: i64| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"INSERT INTO "RunnerJob" (
                     "_id", "createdAt", "updatedAt", "version", "projectId",
                     "targetKubernetesAiAgentId", "kubernetesClusterId", "origin",
                     "stepId", "stepType", "status", "script", "payload",
                     "timeoutInMs", "claimDeadlineAt"
                   )
                   VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, 's1', 'Kubectl', 'Pending', '', '{}'::jsonb, 30000, $6)"#,
            )
            .bind(job_id)
            .bind(pid)
            .bind(k8s_agent_id)
            .bind(k8s_cluster_uuid)
            .bind(origin)
            .bind(Utc::now() + ChronoDuration::seconds(deadline_offset_secs))
            .execute(&pool)
            .await
        }
    };
    // Expired AI job -> must NOT be claimed.
    insert_k8s_job(Uuid::new_v4(), project_id, "AiInvestigation", -60).await?;
    // Cross-project AI job -> must NOT be claimed.
    insert_k8s_job(Uuid::new_v4(), other_project_id, "AiInvestigation", 300).await?;
    // Runbook-origin job -> must NOT be claimed by dedicated AI agent.
    insert_k8s_job(Uuid::new_v4(), project_id, "Runbook", 300).await?;

    let (st_empty, empty_claim) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/claim-next-job",
        &[],
        json!({ "agentId": k8s_agent_id, "agentKey": k8s_agent_key_2 }),
    )
    .await?;
    assert_eq!(st_empty, StatusCode::OK);
    assert_eq!(empty_claim["job"], Value::Null);

    // Valid live AI job in the right project IS claimed and completes with `"status": "Succeeded"`.
    let good_job_id = Uuid::new_v4();
    insert_k8s_job(good_job_id, project_id, "AiRemediation", 300).await?;
    let (st_good, good_claim) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/claim-next-job",
        &[],
        json!({ "agentId": k8s_agent_id, "agentKey": k8s_agent_key_2 }),
    )
    .await?;
    assert_eq!(st_good, StatusCode::OK);
    assert_eq!(good_claim["job"]["jobId"], json!(good_job_id));

    let (st_done, _) = send_json(
        &router,
        Method::POST,
        &format!("/kubernetes-ai-agent-ingest/job/{good_job_id}/result"),
        &[],
        json!({
            "agentId": k8s_agent_id,
            "agentKey": k8s_agent_key_2,
            "status": "Succeeded",
            "output": "pod restarted",
            "exitCode": 0
        }),
    )
    .await?;
    assert_eq!(st_done, StatusCode::OK);
    let final_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "RunnerJob" WHERE "_id" = $1"#)
            .bind(good_job_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(final_status, "Succeeded");

    // 4. A Database Agent's Data Observability work and report, refused.
    let db_server_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DatabaseServer" (
             "_id", "createdAt", "updatedAt", "version", "projectId",
             "name", "slug", "databaseIdentifier", "dbSystem"
           )
           VALUES ($1, NOW(), NOW(), 1, $2, 'Primary PG', $3, 'pg-primary-01', 'postgresql')"#,
    )
    .bind(db_server_id)
    .bind(project_id)
    .bind(format!("primary-pg-{}", db_server_id.simple()))
    .execute(&pool)
    .await?;
    let (st_db_reg, db_reg) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/register",
        &[("x-oneuptime-token", &raw_ingest_key)],
        json!({
            "resourceType": "Database",
            "resourceIdentifier": "pg-primary-01",
            "resourceId": db_server_id.to_string(),
        }),
    )
    .await?;
    assert_eq!(st_db_reg, StatusCode::OK, "db reg failed: {db_reg}");
    let db_agent_id = Uuid::parse_str(db_reg["agentId"].as_str().ok_or("no db agentId")?)?;
    let db_agent_key = db_reg["agentKey"].as_str().ok_or("no db key")?.to_string();
    assert_eq!(db_reg["resourceId"], json!(db_server_id));

    let data_store_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" (
             "_id", "createdAt", "updatedAt", "version", "projectId",
             "storeKey", "name", "kind", "isTableHealthEnabled", "isArchived",
             "tableHealthDatabaseServerId", "tableHealthDatabaseName", "nextTableHealthCollectionAt"
           )
           VALUES ($1, NOW(), NOW(), 1, $2, 'postgres:pg-primary-01:orders', 'Orders DB', 'PostgreSQL', TRUE, FALSE, $3, 'orders', NOW() - INTERVAL '5 minutes')"#,
    )
    .bind(data_store_id)
    .bind(project_id)
    .bind(db_server_id)
    .execute(&pool)
    .await?;

    // On a server built without Data Observability, the agent that asks for its databases'
    // work, or reports what it read, is told so, and no database is claimed or marked
    // collected - the Dashboard shows it waiting, not attempted.
    let refusal =
        json!({ "message": DATA_OBSERVABILITY_NOT_SERVED_MESSAGE, "code": "api_missing" });
    let (st_work, work_resp) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/data-observability/work",
        &[],
        json!({ "agentId": db_agent_id, "agentKey": db_agent_key }),
    )
    .await?;
    assert_eq!(
        (st_work, work_resp),
        (StatusCode::NOT_IMPLEMENTED, refusal.clone())
    );
    let (st_rep, rep_resp) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/data-observability/result",
        &[],
        json!({
            "agentId": db_agent_id,
            "agentKey": db_agent_key,
            "dataStoreId": data_store_id.to_string(),
            "succeeded": true,
            "tables": [
                { "schemaName": "public", "tableName": "orders", "rowCount": 4200, "sizeInBytes": 1048576 }
            ]
        }),
    )
    .await?;
    assert_eq!((st_rep, rep_resp), (StatusCode::NOT_IMPLEMENTED, refusal));

    let (attempted, status, still_due): (Option<chrono::DateTime<chrono::Utc>>, Option<String>, bool) =
        sqlx::query_as(
            r#"SELECT "tableHealthAttemptedAt", "tableHealthStatus", "nextTableHealthCollectionAt" <= NOW() FROM "DataStore" WHERE "_id" = $1"#,
        )
        .bind(data_store_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!((attempted, status, still_due), (None, None, true));
    let assets: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "DataAsset" WHERE "dataStoreId" = $1"#)
            .bind(data_store_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(assets, 0);

    Ok(())
}

/// A Runner deleted in the Dashboard is turned away at once, also by a server that read it before
/// and kept it: its key signs in no more, as Node's read of the Runner's row on every request did
/// (`RunnerAuthorization`).
#[tokio::test]
async fn pg_a_deleted_runner_is_turned_away_by_a_server_that_read_it_before() -> TestResult {
    let (_db, pool) = match ou_db_pg::testing::fresh_pool().await {
        Ok(Some(pair)) => pair,
        Ok(None) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            return Ok(());
        }
        Ok(None) => return Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into()),
        Err(_err) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, NOW(), NOW(), 1, 'Deleted runners', $2)"#,
    )
    .bind(project_id)
    .bind(format!("deleted-runners-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let store = Arc::new(
        PgRunbookStore::new(pool.clone())
            .with_encryption_secrets("deleted-runners-encryption-secret", None),
    );
    let (runner_id, runner_key) = (Uuid::new_v4(), "deleted-runner-secret-key-1");
    store
        .upsert_runner(&RegisteredRunner {
            id: runner_id,
            project_id: Some(project_id),
            key: runner_key.to_string(),
            is_global_runner: false,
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
            connection_status: RunnerConnectionStatus::Disconnected,
            last_alive: None,
        })
        .await?;
    let state = PgRunbookServerState::with_store(
        store,
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        "runner:",
        Arc::new(LocalCacheBackend::new(64)),
    );
    let router = state.router();
    let heartbeat = json!({
        "agentId": runner_id,
        "agentKey": runner_key,
        "agentVersion": "18.7.0",
        "hostInfo": { "os": "linux" },
    });

    // This server reads the Runner, and keeps it, as it signs in.
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/heartbeat",
        &[],
        heartbeat.clone(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Deleted in the Dashboard: the same key is turned away by this server too.
    sqlx::query(r#"DELETE FROM "Runner" WHERE "_id" = $1"#)
        .bind(runner_id)
        .execute(&pool)
        .await?;
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/heartbeat",
        &[],
        heartbeat,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!("Invalid agentId or agentKey"));
    Ok(())
}

/// A runbook deleted in the Dashboard is started by nothing any more, also by a server that read
/// it before and kept it: its webhook answers as one that never was, as Node's read of the row
/// did (`RunbookWebhookAPI`).
#[tokio::test]
async fn pg_a_deleted_runbook_is_started_by_no_server_that_read_it_before() -> TestResult {
    let (_db, pool) = match ou_db_pg::testing::fresh_pool().await {
        Ok(Some(pair)) => pair,
        Ok(None) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            return Ok(());
        }
        Ok(None) => return Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into()),
        Err(_err) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, NOW(), NOW(), 1, 'Deleted runbooks', $2)"#,
    )
    .bind(project_id)
    .bind(format!("deleted-runbooks-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    // A started run is queued, as the server queues it.
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let store = Arc::new(
        PgRunbookStore::new(pool.clone())
            .with_encryption_secrets("deleted-runbooks-encryption-secret", None),
    );
    let (runbook_id, webhook_secret) = (Uuid::new_v4(), generate_webhook_secret_key());
    store
        .upsert_runbook(&Runbook {
            id: runbook_id,
            project_id,
            name: "Restart API".to_string(),
            is_enabled: true,
            is_webhook_enabled: true,
            webhook_secret_key: Some(webhook_secret.clone()),
            steps: vec![RunbookStep {
                id: "look".to_string(),
                name: "Look at it".to_string(),
                step_type: RunbookStepType::Manual.into(),
                script: String::new(),
                payload: json!({}),
                runner_id: None,
                claim_timeout_ms: None,
                timeout_in_ms: 30_000,
                continue_on_error: false,
                order: None,
                require_approval_before_running: false,
                require_approval: false,
            }],
            next_scheduled_run_at: None,
            schedule_interval_secs: None,
        })
        .await?;
    let state = PgRunbookServerState::with_store(
        store,
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        "runbook:",
        Arc::new(LocalCacheBackend::new(64)),
    );
    let router = state.router();
    let webhook = format!("/runbook/webhook/{runbook_id}/{webhook_secret}");

    // This server reads the runbook, and keeps it, as its webhook starts it.
    let (status, body) = send_json(&router, Method::POST, &webhook, &[], json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Deleted in the Dashboard: the row is gone.
    sqlx::query(r#"DELETE FROM "Runbook" WHERE "_id" = $1"#)
        .bind(runbook_id)
        .execute(&pool)
        .await?;
    let (status, body) = send_json(&router, Method::POST, &webhook, &[], json!({})).await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::NOT_FOUND,
            refusal("No runbook webhook answers at this URL. Copy the URL again from the runbook's Triggers page: it changes when someone resets it.")
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_global_runner_takes_jobs_only_of_projects_that_use_them_and_three_of_each_at_once(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = PgRunbookStore::new(pool.clone());
    let mut projects = Vec::new();
    for (name, uses_global_runners) in [("Uses Global Runners", true), ("Turned Them Off", false)] {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug, "useGlobalRunners") VALUES (1, $1, $2, $3) RETURNING _id"#,
        )
        .bind(name)
        .bind(format!("global-claim-{}", Uuid::new_v4().simple()))
        .bind(uses_global_runners)
        .fetch_one(&pool)
        .await?;
        projects.push(id);
    }
    let (uses, turned_off) = (projects[0], projects[1]);
    let global_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "createdAt", "updatedAt", "version", "name", "slug", "key", "isGlobalRunner", "canRunRunbooks")
           VALUES ($1, NOW(), NOW(), 1, 'Global Runner', $2, 'k-global-claim', TRUE, TRUE)"#,
    )
    .bind(global_id)
    .bind(format!("global-claim-{}", global_id.simple()))
    .execute(&pool)
    .await?;
    let job = |project_id: Uuid| {
        let pool = pool.clone();
        async move {
            let job_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "RunnerJob" (
                     "_id", "createdAt", "updatedAt", "version", "projectId", "runsOnGlobalRunner",
                     "origin", "stepId", "stepType", "status", "script", "payload",
                     "timeoutInMs", "claimDeadlineAt"
                   )
                   VALUES ($1, NOW(), NOW(), 1, $2, TRUE, 'Runbook', 's1', 'JavaScript', 'Pending', 'return 1;', '{}'::jsonb, 30000, $3)"#,
            )
            .bind(job_id)
            .bind(project_id)
            .bind(Utc::now() + ChronoDuration::seconds(300))
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(job_id)
        }
    };
    let claim = || {
        store.claim_next_runner_job(
            global_id,
            None,
            true,
            &[RunnerJobOrigin::Runbook],
            &[RunbookStepType::JavaScript],
            Utc::now(),
        )
    };

    // A step of a project that turned global Runners off is never handed to one, also when it
    // was made before.
    let waiting = job(turned_off).await?;
    assert!(claim().await?.is_none());

    // A project that uses them has at most three of its steps on global Runners at once.
    for _ in 0..5 {
        job(uses).await?;
    }
    let mut taken = Vec::new();
    for _ in 0..3 {
        taken.push(claim().await?.ok_or("a step to take")?.job_id);
    }
    assert!(
        claim().await?.is_none(),
        "a fourth step of one project waits"
    );
    sqlx::query(r#"UPDATE "RunnerJob" SET "status" = 'Completed' WHERE "_id" = $1"#)
        .bind(taken[0])
        .execute(&pool)
        .await?;
    assert!(claim().await?.is_some(), "a step that ended makes room");

    let (status,): (String,) =
        sqlx::query_as(r#"SELECT "status" FROM "RunnerJob" WHERE "_id" = $1"#)
            .bind(waiting)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status, "Pending");
    Ok(())
}
