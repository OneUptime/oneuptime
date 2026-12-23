//! Live PostgreSQL, server API, `RunbookJobExecutor`, `RunnerOtlpExporter`,
//! `RunnerIngestClient`, and `RunnerRuntime` behavioral coverage tests for `ou-runbook`.

use async_trait::async_trait;
use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    routing::post,
    Json, Router,
};
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt as _;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_crypto::encrypt;
use ou_db_pg::{UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_jobs::PgJobQueue;
use ou_runbook::pg_store::AiAgentTable;
use ou_runbook::runner_runtime::RunnerOtlpExporter;
use ou_runbook::server_api::DatabaseAgentDataObservability;
use ou_runbook::variables::{
    RunbookVariableRecord, RunbookVariableReference, RunbookVariableScope,
};
use ou_runbook::{
    sha256_hex, DefaultWorkerStepExecutor, PgRunbookServerState, PgRunbookStore,
    RegisteredKubernetesAiAgent, RegisteredResourceAiAgent, RegisteredRunner, Runbook,
    RunbookExecutionEngine, RunbookExecutionStatus, RunbookJobExecutor, RunbookStep,
    RunbookStepType, RunbookTriggerType, RunnerCapabilitySet, RunnerConfig, RunnerConnectionStatus,
    RunnerIngestClient, RunnerJob, RunnerJobOrigin, RunnerJobStatus, RunnerMetricsState,
    RunnerRuntime, ServerSecurityConfig, StartRunbookRequest,
    DATA_OBSERVABILITY_NOT_SERVED_MESSAGE,
};
use ou_runtime::own_telemetry::{
    OtlpLogRecord, OtlpSpanRecord, OtlpSpanStatus, OwnTelemetryCollector,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ENC_SECRET: &str = "cov-pg-runbook-encryption-secret-new";
const PREV_ENC_SECRET: &str = "cov-pg-runbook-encryption-secret-old";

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

fn free_port() -> Result<u16, Box<dyn std::error::Error>> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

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

async fn seed_project(pool: &PgPool, enable_ai: bool) -> Result<Uuid, Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug", "enableAi")
           VALUES ($1, NOW(), NOW(), 1, 'Coverage Project', $2, $3)"#,
    )
    .bind(project_id)
    .bind(format!("cov-proj-{}", project_id.simple()))
    .bind(enable_ai)
    .execute(pool)
    .await?;
    Ok(project_id)
}

#[derive(Debug)]
struct MockDataObsDesk {
    work_mode: Mutex<u8>,
    result_mode: Mutex<u8>,
}

#[async_trait]
impl DatabaseAgentDataObservability for MockDataObsDesk {
    async fn work(&self, agent_id: Uuid, project_id: Uuid) -> Result<Value, String> {
        match *self.work_mode.lock() {
            0 => Ok(json!({
                "stores": [{ "id": agent_id.to_string(), "projectId": project_id.to_string() }]
            })),
            _ => Err("db desk failure".to_string()),
        }
    }

    async fn result(
        &self,
        _agent_id: Uuid,
        _project_id: Uuid,
        body: &Value,
    ) -> Result<Result<Value, String>, String> {
        match *self.result_mode.lock() {
            0 => Ok(Ok(json!({ "recorded": true, "echo": body }))),
            1 => Ok(Err("invalid collection payload".to_string())),
            _ => Err("storage unavailable".to_string()),
        }
    }
}

// ============================================================================
// 1. Live PG Store + RunbookJobExecutor::with_pg_store coverage
// ============================================================================

#[tokio::test]
async fn pg_store_covers_agents_keys_mcp_variables_secrets_linked_records_and_worker_executor(
) -> TestResult {
    let Some((_db, pool)) = pg_pool().await? else {
        return Ok(());
    };
    let pg_jobs = PgJobQueue::new(pool.clone());
    pg_jobs.ensure_schema().await?;

    let project_id = seed_project(&pool, true).await?;
    let store = Arc::new(
        PgRunbookStore::new(pool.clone())
            .with_encryption_secrets(ENC_SECRET, Some(PREV_ENC_SECRET.to_string())),
    );
    let now = Utc::now();

    // 1. TelemetryIngestionKey: encrypted-at-rest fallback with PREVIOUS encryption key rotation!
    let rotated_key_plain = "cov-rotated-ingest-token-secret";
    let rotated_key_cipher = encrypt(rotated_key_plain, PREV_ENC_SECRET);
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey"
             ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "secretKey", "isEnabled")
           VALUES ($1, NOW(), NOW(), 1, $2, 'Rotated Key', $3, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(&rotated_key_cipher)
    .execute(&pool)
    .await?;
    let resolved_rot = store
        .resolve_telemetry_ingest_project(rotated_key_plain, now)
        .await?;
    assert_eq!(resolved_rot, Some(project_id));
    assert!(store
        .resolve_telemetry_ingest_project("totally-wrong-token", now)
        .await?
        .is_none());

    // 2. CloudAccount key: invalid prefix, missing account, expired pending, valid current!
    assert!(store
        .resolve_cloud_ai_agent_key("not-an-ouca-key", now)
        .await?
        .is_none());
    let missing_ca = Uuid::new_v4();
    assert!(store
        .resolve_cloud_ai_agent_key(&format!("ouca_{}_{}", missing_ca, "a".repeat(64)), now)
        .await?
        .is_none());

    let ca_id = Uuid::new_v4();
    let cur_key = format!("ouca_{}_{}", ca_id, "1".repeat(64));
    let expired_key = format!("ouca_{}_{}", ca_id, "2".repeat(64));
    let expired_made_at = (now - ChronoDuration::hours(48)).to_rfc3339();
    sqlx::query(
        r#"INSERT INTO "CloudAccount"
             ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "provider", "accountId", "aiAgentKeys")
           VALUES ($1, NOW(), NOW(), 1, $2, 'Cloud Test', 'AWS', '999888777666', $3)"#,
    )
    .bind(ca_id)
    .bind(project_id)
    .bind(json!({
        "current": { "hash": sha256_hex(&cur_key) },
        "pending": [{ "hash": sha256_hex(&expired_key), "madeAt": expired_made_at }],
        "isOwnKeyRequired": true
    }))
    .execute(&pool)
    .await?;
    let ca_ok = store.resolve_cloud_ai_agent_key(&cur_key, now).await?;
    assert!(ca_ok.is_some_and(|r| r.project_id == project_id && r.cloud_account_id == ca_id));
    assert!(store
        .resolve_cloud_ai_agent_key(&expired_key, now)
        .await?
        .is_none());

    // 3. ExternalMcpServer: BearerToken, Headers (whole-column encrypted JSON string), OAuthClientCredentials (with scope & audience), disabled
    let mcp_oauth_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer"
             ("_id", "version", "projectId", "name", "url", "authType",
              "oauthTokenUrl", "oauthClientId", "oauthClientSecret", "oauthScope", "oauthAudience", "isEnabled")
           VALUES ($1, 1, $2, 'OAuth MCP', 'https://mcp.internal/sse', 'OAuthClientCredentials',
                   'https://idp.internal/token', 'cid-1', $3, 'read:ops', 'mcp-api', true)"#,
    )
    .bind(mcp_oauth_id)
    .bind(project_id)
    .bind(encrypt("oauth-super-secret", ENC_SECRET))
    .execute(&pool)
    .await?;
    let oauth_cfg = store
        .get_external_mcp_server(mcp_oauth_id, project_id)
        .await?
        .ok_or("expected oauth mcp server")?;
    assert!(oauth_cfg.oauth.is_some());
    assert!(oauth_cfg
        .secret_values
        .iter()
        .any(|s| s == "oauth-super-secret"));

    let mcp_enc_hdr_id = Uuid::new_v4();
    let whole_hdr_cipher = encrypt(
        r#"{"X-Api-Key":"hdr-secret-99","X-Empty":"   "}"#,
        ENC_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer"
             ("_id", "version", "projectId", "name", "url", "authType", "headers", "isEnabled")
           VALUES ($1, 1, $2, 'EncHdr MCP', 'https://mcp2.internal', 'Headers', $3, true)"#,
    )
    .bind(mcp_enc_hdr_id)
    .bind(project_id)
    .bind(Value::String(whole_hdr_cipher))
    .execute(&pool)
    .await?;
    let hdr_cfg = store
        .get_external_mcp_server(mcp_enc_hdr_id, project_id)
        .await?
        .ok_or("expected headers mcp server")?;
    assert_eq!(
        hdr_cfg.headers.get("X-Api-Key").map(String::as_str),
        Some("hdr-secret-99")
    );
    assert!(hdr_cfg.mcp_proxy_credential().is_some());
    assert!(format!("{hdr_cfg:?}").contains("header_count"));

    // 4. RunbookVariable upsert (global secret + local plain + runner ACLs) & load with WorkflowVariable fallback!
    let runner_id = Uuid::new_v4();
    let rb_id = Uuid::new_v4();
    store
        .upsert_runner(&RegisteredRunner {
            id: runner_id,
            project_id: Some(project_id),
            key: "runner-key-pg-test".to_string(),
            is_global_runner: false,
            is_kubernetes_agent: true,
            cluster_identifier: Some("eks-pg-cov".to_string()),
            capabilities: RunnerCapabilitySet {
                can_run_runbooks: true,
                can_run_code_fix_tasks: false,
                can_run_ai_commands: true,
            },
            version: Some("18.8.0".to_string()),
            host_info: json!({ "os": "linux" }),
            takes_code_fixes: false,
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: Some(now),
            diagnostic_log_lines: vec!["line-1".to_string()],
        })
        .await?;
    store
        .record_runner_heartbeat(
            runner_id,
            now,
            Some("18.8.1"),
            Some(&json!({ "ok": true })),
            false,
        )
        .await?;
    let loaded_runner = store
        .get_runner(runner_id)
        .await?
        .ok_or("expected loaded runner")?;
    assert_eq!(
        loaded_runner.cluster_identifier.as_deref(),
        Some("eks-pg-cov")
    );
    assert!(loaded_runner.is_kubernetes_agent);

    store
        .upsert_runbook(&Runbook {
            id: rb_id,
            project_id,
            name: "PG Cov Runbook".to_string(),
            is_enabled: true,
            is_webhook_enabled: false,
            webhook_secret_key: None,
            steps: vec![RunbookStep {
                id: "s1".to_string(),
                name: "Manual".to_string(),
                step_type: RunbookStepType::Manual,
                script: String::new(),
                payload: json!({}),
                runner_id: None,
                resource_ai_agent_id: None,
                cluster_identifier: None,
                resource_identifier: None,
                external_mcp_server_id: None,
                secret_variable_names: Vec::new(),
                claim_timeout_ms: None,
                timeout_in_ms: 5_000,
                continue_on_error: false,
                order: Some(0),
                require_approval_before_running: false,
                require_approval: false,
            }],
            next_scheduled_run_at: None,
            schedule_interval_secs: None,
        })
        .await?;

    store
        .upsert_runbook_variable(&RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: None,
            name: "GLOBAL_TOK".to_string(),
            is_secret: true,
            value: None,
            secret_value: Some("sec-val-42".to_string()),
            is_available_to_global_runners: false,
            allow_all_project_runners: false,
            runner_ids: vec![runner_id],
        })
        .await?;
    store
        .upsert_runbook_variable(&RunbookVariableRecord {
            id: Uuid::new_v4(),
            project_id,
            runbook_id: Some(rb_id),
            name: "LOCAL_ENV".to_string(),
            is_secret: false,
            value: Some("staging".to_string()),
            secret_value: None,
            is_available_to_global_runners: true,
            allow_all_project_runners: false,
            runner_ids: Vec::new(),
        })
        .await?;

    // Seed shared WorkflowVariable rows (plain + encrypted secret) for fallback loading.
    sqlx::query(
        r#"INSERT INTO "WorkflowVariable" ("_id", "version", "projectId", "name", "isSecret", "content")
           VALUES ($1, 1, $2, 'WF_SHARED_PLAIN', false, 'wf-plain-val'),
                  ($3, 1, $2, 'WF_SHARED_SECRET', true, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(Uuid::new_v4())
    .bind(encrypt("wf-secret-val", ENC_SECRET))
    .execute(&pool)
    .await?;

    assert!(store
        .load_runbook_variables(project_id, Some(rb_id), &[])
        .await?
        .is_empty());
    let loaded_vars = store
        .load_runbook_variables(
            project_id,
            Some(rb_id),
            &[
                RunbookVariableReference {
                    scope: RunbookVariableScope::Global,
                    name: "GLOBAL_TOK".to_string(),
                },
                RunbookVariableReference {
                    scope: RunbookVariableScope::Local,
                    name: "LOCAL_ENV".to_string(),
                },
                RunbookVariableReference {
                    scope: RunbookVariableScope::Global,
                    name: "WF_SHARED_PLAIN".to_string(),
                },
                RunbookVariableReference {
                    scope: RunbookVariableScope::Global,
                    name: "WF_SHARED_SECRET".to_string(),
                },
            ],
        )
        .await?;
    assert_eq!(loaded_vars.len(), 4);
    assert!(loaded_vars.iter().any(|v| v.name == "GLOBAL_TOK"
        && v.secret_value.as_deref() == Some("sec-val-42")
        && v.runner_ids == vec![runner_id]));
    assert!(loaded_vars.iter().any(
        |v| v.name == "WF_SHARED_SECRET" && v.secret_value.as_deref() == Some("wf-secret-val")
    ));

    // 5. RunbookSecret load_project_secrets (empty, global=false, global=true)
    sqlx::query(
        r#"INSERT INTO "RunbookSecret"
             ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "secretValue", "isAvailableToGlobalRunners")
           VALUES ($1, NOW(), NOW(), 1, $2, 'PRIV_SEC', $3, false),
                  ($4, NOW(), NOW(), 1, $2, 'GLOB_SEC', $5, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(encrypt("priv-val", ENC_SECRET))
    .bind(Uuid::new_v4())
    .bind(encrypt("glob-val", ENC_SECRET))
    .execute(&pool)
    .await?;
    assert!(store
        .load_project_secrets(project_id, &[], false)
        .await?
        .is_empty());
    let names = vec!["PRIV_SEC".to_string(), "GLOB_SEC".to_string()];
    let all_sec = store
        .load_project_secrets(project_id, &names, false)
        .await?;
    assert_eq!(all_sec.len(), 2);
    let glob_sec = store.load_project_secrets(project_id, &names, true).await?;
    assert_eq!(glob_sec.len(), 1);
    assert_eq!(
        glob_sec.get("GLOB_SEC").map(String::as_str),
        Some("glob-val")
    );

    // 6. KubernetesAiAgent & ResourceAiAgent CRUD, posture, tie_agent_to_resource, reclaim, claim_next_dedicated_ai_agent_job
    let k8s_agent_id = Uuid::new_v4();
    let k8s_agent = RegisteredKubernetesAiAgent {
        id: k8s_agent_id,
        project_id,
        cluster_identifier: "k8s-cov-1".to_string(),
        key: String::new(),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(now),
        version: Some("1.0.0".to_string()),
    };
    store
        .upsert_kubernetes_ai_agent(&k8s_agent, "k8s-plain-key")
        .await?;
    assert!(store.get_kubernetes_ai_agent(k8s_agent_id).await?.is_some());
    assert!(store
        .find_kubernetes_ai_agent_by_cluster(project_id, "k8s-cov-1")
        .await?
        .is_some());
    store
        .heartbeat_kubernetes_ai_agent(k8s_agent_id, now)
        .await?;
    store.disconnect_kubernetes_ai_agent(k8s_agent_id).await?;
    let (k8s_total, _) = store
        .count_ai_agents(
            AiAgentTable::Kubernetes,
            project_id,
            now - ChronoDuration::hours(1),
        )
        .await?;
    assert_eq!(k8s_total, 1);

    let db_agent_id = Uuid::new_v4();
    let db_agent = RegisteredResourceAiAgent {
        id: db_agent_id,
        project_id,
        resource_type: "DatabaseServer".to_string(),
        resource_identifier: "postgresql|pg-cov.internal:5432".to_string(),
        resource_name: "pg-cov".to_string(),
        key: String::new(),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(now),
        version: Some("1.0.0".to_string()),
    };
    store
        .upsert_resource_ai_agent(&db_agent, "res-plain-key", None)
        .await?;
    assert!(store.get_resource_ai_agent(db_agent_id).await?.is_some());
    assert!(store
        .find_resource_ai_agent(
            project_id,
            "DatabaseServer",
            "postgresql|pg-cov.internal:5432",
            None
        )
        .await?
        .is_some());
    assert!(store
        .find_agent_resource(project_id, "UnknownResourceType", "abc")
        .await?
        .is_none());
    // Tie before resource exists -> keeps deterministic uuid
    let pre_tie = store.tie_agent_to_resource(db_agent_id).await?;
    assert!(pre_tie.is_some());

    // Now seed DatabaseServer + DatabaseServerEndpoint, then tie -> replaces deterministic UUID!
    let real_db_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug", "databaseIdentifier", "dbSystem")
           VALUES ($1, 1, $2, 'pg-cov', $3, $3, 'postgresql')"#,
    )
    .bind(real_db_id)
    .bind(project_id)
    .bind(format!("pg-cov-{}", real_db_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DatabaseServerEndpoint" ("_id", "version", "projectId", "databaseServerId", "endpoint", "source")
           VALUES ($1, 1, $2, $3, 'pg-cov.internal:5432', 'trace')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(real_db_id)
    .execute(&pool)
    .await?;
    let tied_id = store.tie_agent_to_resource(db_agent_id).await?;
    assert_eq!(tied_id, Some(real_db_id));
    // Also test find_agent_resource by pinned UUID
    let by_uuid = store
        .find_agent_resource(project_id, "DatabaseServer", &real_db_id.to_string())
        .await?;
    assert_eq!(by_uuid, Some(real_db_id));

    store
        .set_resource_ai_agent_posture(db_agent_id, &json!({ "readOnly": true }))
        .await?;
    store.heartbeat_resource_ai_agent(db_agent_id, now).await?;
    store.disconnect_resource_ai_agent(db_agent_id).await?;

    // Claim dedicated ResourceAiAgent job in PG (hits runners_and_jobs.rs:913-950!)
    let res_job = RunnerJob {
        job_id: Uuid::new_v4(),
        project_id,
        runbook_execution_id: None,
        runner_id: None,
        kubernetes_ai_agent_id: None,
        resource_ai_agent_id: Some(db_agent_id),
        cluster_identifier: None,
        resource_identifier: Some("postgresql|pg-cov.internal:5432".to_string()),
        origin: RunnerJobOrigin::AiInvestigation,
        step_id: "res-1".to_string(),
        step_type: RunbookStepType::ResourceCommand,
        status: RunnerJobStatus::Pending,
        script: "SELECT 1".to_string(),
        payload: json!({ "command": "SELECT 1" }),
        secret_variable_names: Vec::new(),
        external_mcp_server_id: None,
        inputs: Value::Null,
        trigger: None,
        timeout_in_ms: 15_000,
        created_at: now,
        claimed_at: None,
        lease_expires_at: None,
        resolved_secret_values: Vec::new(),
        result: None,
    };
    store
        .upsert_job(&res_job, None, Some(now + ChronoDuration::minutes(5)))
        .await?;
    let claimed_res = store
        .claim_next_dedicated_ai_agent_job(
            db_agent_id,
            project_id,
            false,
            "postgresql|pg-cov.internal:5432",
            now,
        )
        .await?;
    assert!(claimed_res.is_some_and(|j| j.job_id == res_job.job_id));

    // Reclaim stale ResourceAiAgent
    let stale_agent_id = Uuid::new_v4();
    store
        .upsert_resource_ai_agent(
            &RegisteredResourceAiAgent {
                id: stale_agent_id,
                project_id,
                resource_type: "Host".to_string(),
                resource_identifier: "stale-host".to_string(),
                resource_name: "stale-host".to_string(),
                key: String::new(),
                connection_status: RunnerConnectionStatus::Disconnected,
                last_alive: Some(now - ChronoDuration::days(30)),
                version: None,
            },
            "stale-key",
            None,
        )
        .await?;
    let reclaimed = store
        .reclaim_resource_ai_agents_silent_since(project_id, now - ChronoDuration::days(7))
        .await?;
    assert_eq!(reclaimed, 1);

    // 7. verify_linked_records_in_project (missing Incident, missing Alert, missing ScheduledMaintenance)
    assert!(
        !store
            .verify_linked_records_in_project(project_id, Some(Uuid::new_v4()), None, None)
            .await?
    );
    assert!(
        !store
            .verify_linked_records_in_project(project_id, None, Some(Uuid::new_v4()), None)
            .await?
    );
    assert!(
        !store
            .verify_linked_records_in_project(project_id, None, None, Some(Uuid::new_v4()))
            .await?
    );
    assert!(
        store
            .verify_linked_records_in_project(project_id, None, None, None)
            .await?
    );

    // 8. mark_runner_disconnected
    store.mark_runner_disconnected(runner_id, now).await?;

    // 9. RunbookJobExecutor::with_pg_store — active execution AND cross-replica already-cancelled execution!
    let (engine, _q) = RunbookExecutionEngine::in_memory();
    let engine = Arc::new(engine);
    engine.upsert_runbook(
        store
            .get_runbook(rb_id)
            .await?
            .ok_or("expected runbook from PG")?,
    );
    let exec = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb_id,
                project_id,
                trigger_type: RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            now,
        )
        .await?;
    store.upsert_execution(&exec).await?;
    assert_eq!(
        store.get_execution_runbook_id(exec.id, project_id).await?,
        Some(rb_id)
    );
    let executor = RunbookJobExecutor::with_pg_store(engine.clone(), store.clone());
    let step_count = executor.execute_by_id(exec.id).await?;
    assert_eq!(step_count, 1);

    // Now test hydrating a cancelled execution from PG via RunbookJobExecutor::with_pg_store
    let exec2 = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb_id,
                project_id,
                trigger_type: RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            now,
        )
        .await?;
    let mut cancelled_in_pg = exec2.clone();
    cancelled_in_pg.status = RunbookExecutionStatus::Cancelled;
    store.upsert_execution(&cancelled_in_pg).await?;
    let (engine2, _q2) = RunbookExecutionEngine::in_memory();
    let engine2 = Arc::new(engine2);
    engine2.upsert_execution(exec2.clone());
    let executor2 = RunbookJobExecutor::with_pg_store(engine2.clone(), store.clone());
    let _ = executor2.execute_by_id(exec2.id).await?;
    assert_eq!(
        engine2.get_execution(exec2.id).map(|e| e.status),
        Some(RunbookExecutionStatus::Cancelled)
    );

    Ok(())
}

// ============================================================================
// 2. PG-backed Server API: K8s AI agent, Resource AI agent, Data Observability,
//    Legacy register-kubernetes-agent, MCP Proxy & Operator API
// ============================================================================

#[tokio::test]
async fn pg_backed_server_api_covers_ai_agents_data_obs_legacy_k8s_and_operators() -> TestResult {
    let Some((_db, pool)) = pg_pool().await? else {
        return Ok(());
    };
    let pg_jobs = PgJobQueue::new(pool.clone());
    pg_jobs.ensure_schema().await?;

    let project_id = seed_project(&pool, true).await?;
    let ingest_key = "cov-pg-ingest-key-999";
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey"
             ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "secretKey", "secretKeyHash", "isEnabled")
           VALUES ($1, NOW(), NOW(), 1, $2, 'API Key', $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(ingest_key)
    .bind(sha256_hex(ingest_key))
    .execute(&pool)
    .await?;

    let store =
        Arc::new(PgRunbookStore::new(pool.clone()).with_encryption_secrets(ENC_SECRET, None));
    let auth = Arc::new(InMemoryAuthResolver::new("cov-jwt-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let admin_id = Uuid::new_v4();
    auth.set_user_global_permissions(
        admin_id.to_string().as_str(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["User".to_owned()],
        },
    );
    auth.set_user_tenant_permissions(
        admin_id.to_string().as_str(),
        project_id.to_string().as_str(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        Vec::new(),
    );
    let admin_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: admin_id.to_string(),
        session_id: Some("sess-cov-admin".to_string()),
        is_master_admin: true,
        exp: Some((Utc::now() + ChronoDuration::hours(1)).timestamp()),
    })?;

    let pg_state = PgRunbookServerState::with_store(
        Arc::clone(&store),
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        Some(auth),
        None,
        format!("cov-rl-{}:", Uuid::new_v4().simple()),
        Arc::new(LocalCacheBackend::new(64)),
    );
    let router = pg_state.router();

    // 1. Kubernetes AI Agent full PG lifecycle
    let (st_empty, empty_body) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/register",
        &[("x-oneuptime-token", ingest_key)],
        json!({ "clusterName": "   " }),
    )
    .await?;
    assert_eq!(st_empty, StatusCode::FORBIDDEN);
    assert_eq!(empty_body["reason"], json!("cluster_name_invalid"));

    let (st_too_long, too_long_body) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/register",
        &[("x-oneuptime-token", ingest_key)],
        json!({ "clusterName": "c".repeat(105) }),
    )
    .await?;
    assert_eq!(st_too_long, StatusCode::FORBIDDEN);
    assert_eq!(too_long_body["reason"], json!("cluster_name_invalid"));

    let (st_kreg, kreg) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/register",
        &[("x-oneuptime-token", ingest_key)],
        json!({ "clusterName": "eks-api-pg", "agentVersion": "18.8.0" }),
    )
    .await?;
    assert_eq!(st_kreg, StatusCode::OK, "k8s reg: {kreg}");
    let k8s_id = Uuid::parse_str(kreg["agentId"].as_str().ok_or("no agentId")?)?;
    let k8s_key = kreg["agentKey"].as_str().ok_or("no agentKey")?.to_string();

    // Duplicate online without previousAgentKey -> 403
    let (st_dup, _) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/register",
        &[("x-oneuptime-token", ingest_key)],
        json!({ "clusterName": "eks-api-pg" }),
    )
    .await?;
    assert_eq!(st_dup, StatusCode::FORBIDDEN);

    // Re-register with previousAgentKey -> 200 rotated key
    let (st_rot, krot) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/register",
        &[("x-oneuptime-token", ingest_key)],
        json!({ "clusterName": "eks-api-pg", "previousAgentKey": k8s_key }),
    )
    .await?;
    assert_eq!(st_rot, StatusCode::OK);
    let k8s_key = krot["agentKey"]
        .as_str()
        .ok_or("no rotated key")?
        .to_string();

    // Legacy register-kubernetes-agent is superseded by this online Kubernetes AI agent -> 403
    let (st_sup, sup_body) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/register-kubernetes-agent",
        &[("x-oneuptime-token", ingest_key)],
        json!({ "clusterName": "eks-api-pg" }),
    )
    .await?;
    assert_eq!(st_sup, StatusCode::FORBIDDEN);
    assert_eq!(sup_body["reason"], json!("superseded_by_ai_agent"));

    // Heartbeat + empty claim + seeded K8s AI job claim + job heartbeat + job result + disconnect
    let (st_hb, _) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/heartbeat",
        &[],
        json!({ "agentId": k8s_id, "agentKey": k8s_key }),
    )
    .await?;
    assert_eq!(st_hb, StatusCode::OK);

    let (st_empty_claim, empty_claim) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/claim-next-job",
        &[],
        json!({ "agentId": k8s_id, "agentKey": k8s_key }),
    )
    .await?;
    assert_eq!(st_empty_claim, StatusCode::OK);
    assert_eq!(empty_claim["job"], Value::Null);

    let k8s_job = RunnerJob {
        job_id: Uuid::new_v4(),
        project_id,
        runbook_execution_id: None,
        runner_id: None,
        kubernetes_ai_agent_id: Some(k8s_id),
        resource_ai_agent_id: None,
        cluster_identifier: Some("eks-api-pg".to_string()),
        resource_identifier: None,
        origin: RunnerJobOrigin::AiInvestigation,
        step_id: "k1".to_string(),
        step_type: RunbookStepType::Kubectl,
        status: RunnerJobStatus::Pending,
        script: "get pods".to_string(),
        payload: json!({ "args": ["get", "pods"] }),
        secret_variable_names: Vec::new(),
        external_mcp_server_id: None,
        inputs: Value::Null,
        trigger: None,
        timeout_in_ms: 15_000,
        created_at: Utc::now(),
        claimed_at: None,
        lease_expires_at: None,
        resolved_secret_values: Vec::new(),
        result: None,
    };
    store
        .upsert_job(
            &k8s_job,
            None,
            Some(Utc::now() + ChronoDuration::minutes(5)),
        )
        .await?;
    let (st_claim, claimed) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/claim-next-job",
        &[],
        json!({ "agentId": k8s_id, "agentKey": k8s_key }),
    )
    .await?;
    assert_eq!(st_claim, StatusCode::OK);
    assert_eq!(claimed["job"]["jobId"], json!(k8s_job.job_id));

    let (st_bad_jid, _) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/job/not-a-uuid/heartbeat",
        &[],
        json!({ "agentId": k8s_id, "agentKey": k8s_key }),
    )
    .await?;
    assert_eq!(st_bad_jid, StatusCode::BAD_REQUEST);

    let (st_jhb, _) = send_json(
        &router,
        Method::POST,
        &format!(
            "/kubernetes-ai-agent-ingest/job/{}/heartbeat",
            k8s_job.job_id
        ),
        &[],
        json!({ "agentId": k8s_id, "agentKey": k8s_key }),
    )
    .await?;
    assert_eq!(st_jhb, StatusCode::OK);

    let (st_jres, jres) = send_json(
        &router,
        Method::POST,
        &format!("/kubernetes-ai-agent-ingest/job/{}/result", k8s_job.job_id),
        &[],
        json!({
            "agentId": k8s_id,
            "agentKey": k8s_key,
            "success": true,
            "output": format!("pods ok leak={k8s_key}")
        }),
    )
    .await?;
    assert_eq!(st_jres, StatusCode::OK);
    assert_eq!(jres["accepted"], json!(true));

    let (st_kdisc, _) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/disconnect",
        &[],
        json!({ "agentId": k8s_id, "agentKey": k8s_key }),
    )
    .await?;
    assert_eq!(st_kdisc, StatusCode::OK);

    // 2. Resource AI Agent full PG lifecycle + Data Observability desk (501, 200, 400, 500) + credential refusal
    let (st_rreg, rreg) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/register",
        &[("x-oneuptime-token", ingest_key)],
        json!({
            "resourceType": "DatabaseServer",
            "resourceIdentifier": "postgresql|db-api.internal:5432",
            "agentVersion": "18.8.0"
        }),
    )
    .await?;
    assert_eq!(st_rreg, StatusCode::OK, "res reg: {rreg}");
    let res_id = Uuid::parse_str(rreg["agentId"].as_str().ok_or("no res agentId")?)?;
    let res_key = rreg["agentKey"]
        .as_str()
        .ok_or("no res agentKey")?
        .to_string();

    // Heartbeat with posture
    let (st_rhb, _) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/heartbeat",
        &[],
        json!({
            "agentId": res_id,
            "agentKey": res_key,
            "posture": { "readOnly": true, "engine": "postgresql" }
        }),
    )
    .await?;
    assert_eq!(st_rhb, StatusCode::OK);

    // Data Observability: 501 when no desk is wired
    let (st_501, body_501) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/data-observability/work",
        &[],
        json!({ "agentId": res_id, "agentKey": res_key }),
    )
    .await?;
    assert_eq!(st_501, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(
        body_501["message"],
        json!(DATA_OBSERVABILITY_NOT_SERVED_MESSAGE)
    );

    // Attach MockDataObsDesk -> test 200 work, 500 work, 200 result, 400 result, 500 result!
    let desk = Arc::new(MockDataObsDesk {
        work_mode: Mutex::new(0),
        result_mode: Mutex::new(0),
    });
    pg_state.server_state().set_data_observability(desk.clone());
    assert!(pg_state.server_state().serves_data_observability());
    let (st_w200, _) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/data-observability/work",
        &[],
        json!({ "agentId": res_id, "agentKey": res_key }),
    )
    .await?;
    assert_eq!(st_w200, StatusCode::OK);

    *desk.work_mode.lock() = 1;
    let (st_w500, _) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/data-observability/work",
        &[],
        json!({ "agentId": res_id, "agentKey": res_key }),
    )
    .await?;
    assert_eq!(st_w500, StatusCode::INTERNAL_SERVER_ERROR);

    let (st_r200, _) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/data-observability/result",
        &[],
        json!({ "agentId": res_id, "agentKey": res_key, "metrics": [] }),
    )
    .await?;
    assert_eq!(st_r200, StatusCode::OK);

    *desk.result_mode.lock() = 1;
    let (st_r400, _) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/data-observability/result",
        &[],
        json!({ "agentId": res_id, "agentKey": res_key }),
    )
    .await?;
    assert_eq!(st_r400, StatusCode::BAD_REQUEST);

    *desk.result_mode.lock() = 2;
    let (st_r500, _) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/data-observability/result",
        &[],
        json!({ "agentId": res_id, "agentKey": res_key }),
    )
    .await?;
    assert_eq!(st_r500, StatusCode::INTERNAL_SERVER_ERROR);

    // Seed credential-bearing ResourceCommand job -> refused at claim! Then normal job -> claimed, heartbeated, submitted!
    let bad_cred_job = RunnerJob {
        job_id: Uuid::new_v4(),
        project_id,
        runbook_execution_id: None,
        runner_id: None,
        kubernetes_ai_agent_id: None,
        resource_ai_agent_id: Some(res_id),
        cluster_identifier: None,
        resource_identifier: Some("postgresql|db-api.internal:5432".to_string()),
        origin: RunnerJobOrigin::AiInvestigation,
        step_id: "rc-bad".to_string(),
        step_type: RunbookStepType::ResourceCommand,
        status: RunnerJobStatus::Pending,
        script: "SELECT 1".to_string(),
        payload: json!({ "password": "nope" }),
        secret_variable_names: Vec::new(),
        external_mcp_server_id: None,
        inputs: Value::Null,
        trigger: None,
        timeout_in_ms: 10_000,
        created_at: Utc::now(),
        claimed_at: None,
        lease_expires_at: None,
        resolved_secret_values: Vec::new(),
        result: None,
    };
    store
        .upsert_job(
            &bad_cred_job,
            None,
            Some(Utc::now() + ChronoDuration::minutes(5)),
        )
        .await?;
    let (st_rc_refused, rc_refused) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/claim-next-job",
        &[],
        json!({ "agentId": res_id, "agentKey": res_key }),
    )
    .await?;
    assert_eq!(st_rc_refused, StatusCode::OK);
    assert_eq!(rc_refused["job"], Value::Null);

    let ok_res_job = RunnerJob {
        job_id: Uuid::new_v4(),
        payload: json!({ "command": "pg_stat_activity" }),
        step_id: "rc-ok".to_string(),
        ..bad_cred_job
    };
    store
        .upsert_job(
            &ok_res_job,
            None,
            Some(Utc::now() + ChronoDuration::minutes(5)),
        )
        .await?;
    let (st_rc_ok, rc_ok) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/claim-next-job",
        &[],
        json!({ "agentId": res_id, "agentKey": res_key }),
    )
    .await?;
    assert_eq!(st_rc_ok, StatusCode::OK);
    assert_eq!(rc_ok["job"]["jobId"], json!(ok_res_job.job_id));

    let (st_rhb_job, _) = send_json(
        &router,
        Method::POST,
        &format!(
            "/resource-ai-agent-ingest/job/{}/heartbeat",
            ok_res_job.job_id
        ),
        &[],
        json!({ "agentId": res_id, "agentKey": res_key }),
    )
    .await?;
    assert_eq!(st_rhb_job, StatusCode::OK);

    let (st_rres_job, rres_job) = send_json(
        &router,
        Method::POST,
        &format!("/resource-ai-agent-ingest/job/{}/result", ok_res_job.job_id),
        &[],
        json!({
            "agentId": res_id,
            "agentKey": res_key,
            "success": true,
            "output": "rows=5"
        }),
    )
    .await?;
    assert_eq!(st_rres_job, StatusCode::OK);
    assert_eq!(rres_job["accepted"], json!(true));

    let (st_rdisc, _) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/disconnect",
        &[],
        json!({ "agentId": res_id, "agentKey": res_key }),
    )
    .await?;
    assert_eq!(st_rdisc, StatusCode::OK);

    // 3. Legacy POST /runner-ingest/register-kubernetes-agent on fresh cluster: first_bind -> conflict 403 -> rotated already_bound -> runner disconnect
    let (st_leg1, leg1) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/register-kubernetes-agent",
        &[("x-oneuptime-token", ingest_key)],
        json!({ "clusterName": "legacy-eks-cov", "agentVersion": "14.0.8" }),
    )
    .await?;
    assert_eq!(st_leg1, StatusCode::OK, "legacy reg: {leg1}");
    assert_eq!(leg1["bindingState"], json!("first_bind"));
    let leg_runner_id = leg1["runnerId"].as_str().ok_or("no runnerId")?.to_string();
    let leg_runner_key = leg1["runnerKey"]
        .as_str()
        .ok_or("no runnerKey")?
        .to_string();

    // Online conflict without previousRunnerKey -> 403
    let (st_leg_dup, leg_dup) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/register-kubernetes-agent",
        &[("x-oneuptime-token", ingest_key)],
        json!({ "clusterName": "legacy-eks-cov" }),
    )
    .await?;
    assert_eq!(st_leg_dup, StatusCode::FORBIDDEN);
    assert_eq!(leg_dup["reason"], json!("previous_instance_online"));

    // Continuity rotation with previousRunnerKey -> 200 already_bound
    let (st_leg2, leg2) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/register-kubernetes-agent",
        &[("x-oneuptime-token", ingest_key)],
        json!({
            "clusterName": "legacy-eks-cov",
            "previousRunnerKey": leg_runner_key,
            "agentVersion": "14.0.9"
        }),
    )
    .await?;
    assert_eq!(st_leg2, StatusCode::OK);
    assert_eq!(leg2["bindingState"], json!("already_bound"));
    let leg_runner_key2 = leg2["runnerKey"].as_str().ok_or("no rotated runnerKey")?;

    let (st_ldisc, _) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/disconnect",
        &[],
        json!({ "agentId": leg_runner_id, "agentKey": leg_runner_key2 }),
    )
    .await?;
    assert_eq!(st_ldisc, StatusCode::OK);

    // 4. Operator cancel via AuthResolver (master admin JWT) on active execution in PG + second cancel (already terminal)
    let rb_id = Uuid::new_v4();
    store
        .upsert_runbook(&Runbook {
            id: rb_id,
            project_id,
            name: "Cancel Test".to_string(),
            is_enabled: true,
            is_webhook_enabled: false,
            webhook_secret_key: None,
            steps: vec![RunbookStep {
                id: "m1".to_string(),
                name: "Manual".to_string(),
                step_type: RunbookStepType::Manual,
                script: String::new(),
                payload: json!({}),
                runner_id: None,
                resource_ai_agent_id: None,
                cluster_identifier: None,
                resource_identifier: None,
                external_mcp_server_id: None,
                secret_variable_names: Vec::new(),
                claim_timeout_ms: None,
                timeout_in_ms: 5_000,
                continue_on_error: false,
                order: Some(0),
                require_approval_before_running: false,
                require_approval: false,
            }],
            next_scheduled_run_at: None,
            schedule_interval_secs: None,
        })
        .await?;
    let auth_header = format!("Bearer {admin_jwt}");
    let proj_str = project_id.to_string();
    let (st_start, started) = send_json(
        &router,
        Method::POST,
        &format!("/runbook/run/{rb_id}"),
        &[("authorization", &auth_header), ("x-project-id", &proj_str)],
        json!({}),
    )
    .await?;
    assert_eq!(st_start, StatusCode::OK, "start exec: {started}");
    let exec_id = started["runbookExecutionId"]
        .as_str()
        .ok_or("expected runbookExecutionId")?;

    let (st_cancel1, c1) = send_json(
        &router,
        Method::POST,
        &format!("/runbook/execution/{exec_id}/cancel"),
        &[("authorization", &auth_header), ("x-project-id", &proj_str)],
        json!({}),
    )
    .await?;
    assert_eq!(st_cancel1, StatusCode::OK, "cancel 1: {c1}");

    // Second cancel on already-cancelled execution returns 200 with terminal status
    let (st_cancel2, _) = send_json(
        &router,
        Method::POST,
        &format!("/runbook/execution/{exec_id}/cancel"),
        &[("authorization", &auth_header), ("x-project-id", &proj_str)],
        json!({}),
    )
    .await?;
    assert_eq!(st_cancel2, StatusCode::OK);

    // Cancel nonexistent execution -> 404
    let (st_cancel_404, _) = send_json(
        &router,
        Method::POST,
        &format!("/runbook/execution/{}/cancel", Uuid::new_v4()),
        &[("authorization", &auth_header), ("x-project-id", &proj_str)],
        json!({}),
    )
    .await?;
    assert_eq!(st_cancel_404, StatusCode::NOT_FOUND);

    // Also exercise /host-ai-agent-ingest/register + invalid resourceType + unknown pinned DatabaseServer UUID
    let (st_host_reg, _) = send_json(
        &router,
        Method::POST,
        "/host-ai-agent-ingest/register",
        &[("x-oneuptime-token", ingest_key)],
        json!({ "resourceIdentifier": "web-cov-01", "agentVersion": "18.8.0" }),
    )
    .await?;
    assert_eq!(st_host_reg, StatusCode::OK);

    let (st_bad_rt, bad_rt) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/register",
        &[("x-oneuptime-token", ingest_key)],
        json!({ "resourceType": "NotAResourceKind", "resourceIdentifier": "x" }),
    )
    .await?;
    assert_eq!(st_bad_rt, StatusCode::FORBIDDEN);
    assert_eq!(bad_rt["reason"], json!("resource_type_invalid"));

    let (st_missing_db, missing_db) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/register",
        &[("x-oneuptime-token", ingest_key)],
        json!({
            "resourceType": "DatabaseServer",
            "resourceIdentifier": Uuid::new_v4().to_string()
        }),
    )
    .await?;
    assert_eq!(st_missing_db, StatusCode::FORBIDDEN);
    assert_eq!(missing_db["reason"], json!("resource_not_found"));

    // 5. Legacy k8s Runner online blocks Kubernetes AI Agent registration with 403 `legacy_runner_online`!
    let (st_leg_on, _) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/register-kubernetes-agent",
        &[("x-oneuptime-token", ingest_key)],
        json!({ "clusterName": "legacy-online-eks", "agentVersion": "14.0.8" }),
    )
    .await?;
    assert_eq!(st_leg_on, StatusCode::OK);
    let (st_k8s_blocked, k8s_blocked) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/register",
        &[("x-oneuptime-token", ingest_key)],
        json!({ "clusterName": "legacy-online-eks" }),
    )
    .await?;
    assert_eq!(st_k8s_blocked, StatusCode::FORBIDDEN);
    assert_eq!(k8s_blocked["reason"], json!("legacy_runner_online"));

    // 6. Runner ingress + MCP proxy error/success prep + job heartbeat 404 & stop + job result accepted=false & parent wake + long-poll waitSeconds=1
    let proj_runner_id = Uuid::new_v4();
    let proj_runner_key = "cov-proj-runner-key-abc";
    store
        .upsert_runner(&RegisteredRunner {
            id: proj_runner_id,
            project_id: Some(project_id),
            key: proj_runner_key.to_string(),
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

    // Disabled ExternalMcpServer + Enabled ExternalMcpServer
    let disabled_mcp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" ("_id", "version", "projectId", "name", "url", "authType", "isEnabled")
           VALUES ($1, 1, $2, 'Disabled MCP', 'https://dis.internal', 'None', false)"#,
    )
    .bind(disabled_mcp_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let enabled_mcp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" ("_id", "version", "projectId", "name", "url", "authType", "bearerToken", "isEnabled")
           VALUES ($1, 1, $2, 'Enabled MCP', 'https://en.internal', 'BearerToken', $3, true)"#,
    )
    .bind(enabled_mcp_id)
    .bind(project_id)
    .bind(encrypt("mcp-tok-secret", ENC_SECRET))
    .execute(&pool)
    .await?;

    let mk_mcp_job = |step_id: &str, server_id: Option<Uuid>, payload: Value| RunnerJob {
        job_id: Uuid::new_v4(),
        project_id,
        runbook_execution_id: None,
        runner_id: Some(proj_runner_id),
        kubernetes_ai_agent_id: None,
        resource_ai_agent_id: None,
        cluster_identifier: None,
        resource_identifier: None,
        origin: RunnerJobOrigin::AiInvestigation,
        step_id: step_id.to_string(),
        step_type: RunbookStepType::McpProxy,
        status: RunnerJobStatus::Pending,
        script: String::new(),
        payload,
        secret_variable_names: Vec::new(),
        external_mcp_server_id: server_id,
        inputs: Value::Null,
        trigger: None,
        timeout_in_ms: 10_000,
        created_at: Utc::now(),
        claimed_at: None,
        lease_expires_at: None,
        resolved_secret_values: Vec::new(),
        result: None,
    };
    let dl = Some(Utc::now() + ChronoDuration::minutes(5));
    // Seed invalid-server, missing-server, disabled-server, and stdio MCP jobs
    let base_ts = Utc::now();
    for (idx, mut job) in [
        mk_mcp_job(
            "mcp-invalid",
            None,
            json!({ "transportMode": "PrivateHttp" }),
        ),
        mk_mcp_job(
            "mcp-missing",
            Some(Uuid::new_v4()),
            json!({ "transportMode": "PrivateHttp" }),
        ),
        mk_mcp_job(
            "mcp-disabled",
            Some(disabled_mcp_id),
            json!({ "serverId": disabled_mcp_id.to_string(), "transportMode": "PrivateHttp" }),
        ),
        mk_mcp_job(
            "mcp-stdio",
            Some(enabled_mcp_id),
            json!({ "serverId": enabled_mcp_id.to_string(), "transportMode": "Stdio" }),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        job.created_at = base_ts + ChronoDuration::seconds(idx as i64);
        store.upsert_job(&job, None, dl).await?;
    }
    // Across 4 claims, 3 fail invalid/missing/disabled MCP proxy prep and 1 returns the stdio job!
    let mut claimed_mcp_jid = String::new();
    for _ in 0..4 {
        let (st_mcp_claim, mcp_claim) = send_json(
            &router,
            Method::POST,
            "/runner-ingest/claim-next-job",
            &[],
            json!({
                "agentId": proj_runner_id,
                "agentKey": proj_runner_key,
                "features": ["mcp-proxy"]
            }),
        )
        .await?;
        assert_eq!(st_mcp_claim, StatusCode::OK);
        if let Some(jid) = mcp_claim["job"]["jobId"].as_str() {
            claimed_mcp_jid = jid.to_string();
        }
    }
    assert!(
        !claimed_mcp_jid.is_empty(),
        "expected stdio mcp job to be claimed"
    );

    // Job heartbeat for nonexistent job -> 404
    let (st_jhb_404, _) = send_json(
        &router,
        Method::POST,
        &format!("/runner-ingest/job/{}/heartbeat", Uuid::new_v4()),
        &[],
        json!({ "agentId": proj_runner_id, "agentKey": proj_runner_key }),
    )
    .await?;
    assert_eq!(st_jhb_404, StatusCode::NOT_FOUND);

    // Job result submitted by wrong owner -> accepted: false
    let other_runner_id = Uuid::new_v4();
    store
        .upsert_runner(&RegisteredRunner {
            id: other_runner_id,
            project_id: Some(project_id),
            key: "other-runner-key".to_string(),
            is_global_runner: false,
            is_kubernetes_agent: false,
            cluster_identifier: None,
            capabilities: RunnerCapabilitySet::default(),
            version: None,
            host_info: json!({}),
            takes_code_fixes: false,
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: Some(Utc::now()),
            diagnostic_log_lines: Vec::new(),
        })
        .await?;
    let (st_wrong_owner, wrong_owner_body) = send_json(
        &router,
        Method::POST,
        &format!("/runner-ingest/job/{claimed_mcp_jid}/result"),
        &[],
        json!({
            "agentId": other_runner_id,
            "agentKey": "other-runner-key",
            "success": true,
            "output": "hijack"
        }),
    )
    .await?;
    assert_eq!(st_wrong_owner, StatusCode::OK);
    assert_eq!(wrong_owner_body["accepted"], json!(false));

    // Now turn Enable AI OFF on Project -> held job heartbeat returns stop=true, and K8s/Resource AI claim refuses AI jobs!
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = false WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    // Attach an aiRunId to claimed_mcp_jid so it is NOT treated as an access-test job!
    sqlx::query(r#"UPDATE "RunnerJob" SET "aiRunId" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(&claimed_mcp_jid)?)
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await?;
    let (st_stop_hb, stop_hb) = send_json(
        &router,
        Method::POST,
        &format!("/runner-ingest/job/{claimed_mcp_jid}/heartbeat"),
        &[],
        json!({ "agentId": proj_runner_id, "agentKey": proj_runner_key }),
    )
    .await?;
    assert_eq!(st_stop_hb, StatusCode::OK);
    assert_eq!(stop_hb["stop"], json!(true));

    // Seed an AI-run job for K8s AI agent & Resource AI agent while Enable AI is OFF -> both refused at claim!
    let k8s_off_job = RunnerJob {
        job_id: Uuid::new_v4(),
        project_id,
        runbook_execution_id: None,
        runner_id: None,
        kubernetes_ai_agent_id: Some(k8s_id),
        resource_ai_agent_id: None,
        cluster_identifier: Some("eks-api-pg".to_string()),
        resource_identifier: None,
        origin: RunnerJobOrigin::AiRemediation,
        step_id: "k-off".to_string(),
        step_type: RunbookStepType::Kubectl,
        status: RunnerJobStatus::Pending,
        script: "delete pod x".to_string(),
        payload: json!({ "args": ["delete", "pod", "x"] }),
        secret_variable_names: Vec::new(),
        external_mcp_server_id: None,
        inputs: Value::Null,
        trigger: None,
        timeout_in_ms: 10_000,
        created_at: Utc::now(),
        claimed_at: None,
        lease_expires_at: None,
        resolved_secret_values: Vec::new(),
        result: None,
    };
    store.upsert_job(&k8s_off_job, None, dl).await?;
    let (st_koff, koff_body) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/claim-next-job",
        &[],
        json!({ "agentId": k8s_id, "agentKey": k8s_key }),
    )
    .await?;
    assert_eq!(st_koff, StatusCode::OK);
    assert_eq!(koff_body["job"], Value::Null);

    let res_off_job = RunnerJob {
        job_id: Uuid::new_v4(),
        project_id,
        runbook_execution_id: None,
        runner_id: None,
        kubernetes_ai_agent_id: None,
        resource_ai_agent_id: Some(res_id),
        cluster_identifier: None,
        resource_identifier: Some("postgresql|db-api.internal:5432".to_string()),
        origin: RunnerJobOrigin::AiRemediation,
        step_id: "r-off".to_string(),
        step_type: RunbookStepType::ResourceCommand,
        status: RunnerJobStatus::Pending,
        script: "VACUUM".to_string(),
        payload: json!({ "command": "VACUUM" }),
        secret_variable_names: Vec::new(),
        external_mcp_server_id: None,
        inputs: Value::Null,
        trigger: None,
        timeout_in_ms: 10_000,
        created_at: Utc::now(),
        claimed_at: None,
        lease_expires_at: None,
        resolved_secret_values: Vec::new(),
        result: None,
    };
    store.upsert_job(&res_off_job, None, dl).await?;
    let (st_roff, roff_body) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/claim-next-job",
        &[],
        json!({ "agentId": res_id, "agentKey": res_key }),
    )
    .await?;
    assert_eq!(st_roff, StatusCode::OK);
    assert_eq!(roff_body["job"], Value::Null);

    // Empty runner claim with waitSeconds: 1 -> long-poll timeout returns pollAfterSeconds: 0
    let (st_lp, lp_body) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/claim-next-job",
        &[],
        json!({
            "agentId": proj_runner_id,
            "agentKey": proj_runner_key,
            "origins": ["Runbook"],
            "stepTypes": ["Bash"],
            "waitSeconds": 1
        }),
    )
    .await?;
    assert_eq!(st_lp, StatusCode::OK);
    assert_eq!(lp_body["pollAfterSeconds"], json!(0));

    // 7. PG-backed Engine runner resolution (Refused when Bash step has no Runner and no default runner) + PgRunbookServerState::new!
    let fresh_state = PgRunbookServerState::new(
        pool.clone(),
        None,
        None,
        Arc::new(LocalCacheBackend::new(16)),
    );
    let rb_refuse_id = Uuid::new_v4();
    fresh_state
        .store()
        .upsert_runbook(&Runbook {
            id: rb_refuse_id,
            project_id,
            name: "No Runner Bash".to_string(),
            is_enabled: true,
            is_webhook_enabled: false,
            webhook_secret_key: None,
            steps: vec![
                RunbookStep {
                    id: "b-cont".to_string(),
                    name: "Cont".to_string(),
                    step_type: RunbookStepType::Bash,
                    script: "echo 1".to_string(),
                    payload: json!({}),
                    runner_id: None,
                    resource_ai_agent_id: None,
                    cluster_identifier: None,
                    resource_identifier: None,
                    external_mcp_server_id: None,
                    secret_variable_names: Vec::new(),
                    claim_timeout_ms: None,
                    timeout_in_ms: 5_000,
                    continue_on_error: true,
                    order: Some(0),
                    require_approval_before_running: false,
                    require_approval: false,
                },
                RunbookStep {
                    id: "b-stop".to_string(),
                    name: "Stop".to_string(),
                    step_type: RunbookStepType::Bash,
                    script: "echo 2".to_string(),
                    payload: json!({}),
                    runner_id: None,
                    resource_ai_agent_id: None,
                    cluster_identifier: None,
                    resource_identifier: None,
                    external_mcp_server_id: None,
                    secret_variable_names: Vec::new(),
                    claim_timeout_ms: None,
                    timeout_in_ms: 5_000,
                    continue_on_error: false,
                    order: Some(1),
                    require_approval_before_running: false,
                    require_approval: false,
                },
            ],
            next_scheduled_run_at: None,
            schedule_interval_secs: None,
        })
        .await?;
    fresh_state.engine().upsert_runbook(
        fresh_state
            .store()
            .get_runbook(rb_refuse_id)
            .await?
            .ok_or("expected refuse runbook")?,
    );
    let ref_exec = fresh_state
        .engine()
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb_refuse_id,
                project_id,
                trigger_type: RunbookTriggerType::Webhook,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            Utc::now(),
        )
        .await?;
    let failed_ref = fresh_state
        .engine()
        .run_execution(ref_exec.id, Utc::now())
        .await?;
    assert_eq!(failed_ref.status, RunbookExecutionStatus::Failed);

    // Runner job tied to a parent RunbookExecution: submitting result wakes parent execution in PG!
    let rb_wake_id = Uuid::new_v4();
    let rb_wake = Runbook {
        id: rb_wake_id,
        project_id,
        name: "Wake Parent".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![RunbookStep {
            id: "b-wake".to_string(),
            name: "Wake".to_string(),
            step_type: RunbookStepType::Bash,
            script: "echo wake".to_string(),
            payload: json!({}),
            runner_id: Some(proj_runner_id),
            resource_ai_agent_id: None,
            cluster_identifier: None,
            resource_identifier: None,
            external_mcp_server_id: None,
            secret_variable_names: Vec::new(),
            claim_timeout_ms: None,
            timeout_in_ms: 5_000,
            continue_on_error: false,
            order: Some(0),
            require_approval_before_running: false,
            require_approval: false,
        }],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    };
    store.upsert_runbook(&rb_wake).await?;
    pg_state.engine().upsert_runbook(rb_wake);
    let wake_exec = pg_state
        .engine()
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb_wake_id,
                project_id,
                trigger_type: RunbookTriggerType::Schedule,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            Utc::now(),
        )
        .await?;
    let waiting_exec = pg_state
        .engine()
        .run_execution(wake_exec.id, Utc::now())
        .await?;
    assert_eq!(waiting_exec.status, RunbookExecutionStatus::WaitingOnRunner);
    store.upsert_execution(&waiting_exec).await?;
    let wake_job_id = waiting_exec.step_executions[0]
        .runner_job_id
        .ok_or("expected runner job id")?;
    let wake_job = pg_state
        .engine()
        .get_job(wake_job_id)
        .ok_or("expected wake job in engine")?;
    store.upsert_job(&wake_job, None, dl).await?;

    let (st_wclaim, wclaim) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/claim-next-job",
        &[],
        json!({
            "agentId": proj_runner_id,
            "agentKey": proj_runner_key,
            "origins": ["Runbook"],
            "stepTypes": ["Bash"]
        }),
    )
    .await?;
    assert_eq!(st_wclaim, StatusCode::OK);
    assert_eq!(wclaim["job"]["jobId"], json!(wake_job_id));

    let (st_wres, wres) = send_json(
        &router,
        Method::POST,
        &format!("/runner-ingest/job/{wake_job_id}/result"),
        &[],
        json!({
            "agentId": proj_runner_id,
            "agentKey": proj_runner_key,
            "success": true,
            "output": "woke up!"
        }),
    )
    .await?;
    assert_eq!(st_wres, StatusCode::OK);
    assert_eq!(wres["accepted"], json!(true));

    // 8. Server API redactor, in-memory `ouca_` auth surface check, and per-key registration RPM rate limit (429)
    assert!(!pg_state.server_state().redacts_ai_job_text_for_models());
    pg_state
        .server_state()
        .set_ai_job_text_redactor(|text| text.replace("REDACT_ME", "[REDACTED]"));
    assert!(pg_state.server_state().redacts_ai_job_text_for_models());

    let mem_ca_id = Uuid::new_v4();
    let mem_ouca_key = format!("ouca_{}_{}", mem_ca_id, "c".repeat(64));
    pg_state
        .server_state()
        .add_cloud_ai_agent_key(&mem_ouca_key, project_id, mem_ca_id);
    // `ouca_` key refused on Kubernetes AI Agent surface (401), accepted on Resource surface (200)!
    let (st_ouca_k8s, _) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/register",
        &[("x-oneuptime-token", &mem_ouca_key)],
        json!({ "clusterName": "nope-ouca" }),
    )
    .await?;
    assert_eq!(st_ouca_k8s, StatusCode::UNAUTHORIZED);
    let (st_ouca_res, _) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/register",
        &[("x-oneuptime-token", &mem_ouca_key)],
        json!({ "resourceType": "AwsAccount", "resourceIdentifier": mem_ca_id.to_string() }),
    )
    .await?;
    assert_eq!(st_ouca_res, StatusCode::OK);

    // Per-key `requestsPerMinuteLimit = 1` triggers 429 on 2nd registration!
    let limited_key = "cov-limited-ingest-key-rpm-1";
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey"
             ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "secretKey", "secretKeyHash", "isEnabled", "requestsPerMinuteLimit")
           VALUES ($1, NOW(), NOW(), 1, $2, 'RPM1 Key', $3, $4, true, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(limited_key)
    .bind(sha256_hex(limited_key))
    .execute(&pool)
    .await?;
    let (st_rpm1, _) = send_json(
        &router,
        Method::POST,
        "/host-ai-agent-ingest/register",
        &[("x-oneuptime-token", limited_key)],
        json!({ "resourceIdentifier": "rpm-host-1" }),
    )
    .await?;
    assert_eq!(st_rpm1, StatusCode::OK);
    let (st_rpm2, _) = send_json(
        &router,
        Method::POST,
        "/host-ai-agent-ingest/register",
        &[("x-oneuptime-token", limited_key)],
        json!({ "resourceIdentifier": "rpm-host-2" }),
    )
    .await?;
    assert_eq!(st_rpm2, StatusCode::TOO_MANY_REQUESTS);

    // 9. Operator webhook-secret generate-on-read + reset in PG + GET webhook 405 + manual step complete/skip routes!
    let wh_rb_id = Uuid::new_v4();
    store
        .upsert_runbook(&Runbook {
            id: wh_rb_id,
            project_id,
            name: "Webhook Secret PG".to_string(),
            is_enabled: true,
            is_webhook_enabled: true,
            webhook_secret_key: None,
            steps: vec![
                RunbookStep {
                    id: "m1".to_string(),
                    name: "Manual 1".to_string(),
                    step_type: RunbookStepType::Manual,
                    script: String::new(),
                    payload: json!({}),
                    runner_id: None,
                    resource_ai_agent_id: None,
                    cluster_identifier: None,
                    resource_identifier: None,
                    external_mcp_server_id: None,
                    secret_variable_names: Vec::new(),
                    claim_timeout_ms: None,
                    timeout_in_ms: 5_000,
                    continue_on_error: false,
                    order: Some(0),
                    require_approval_before_running: false,
                    require_approval: false,
                },
                RunbookStep {
                    id: "m2".to_string(),
                    name: "Manual 2".to_string(),
                    step_type: RunbookStepType::Manual,
                    script: String::new(),
                    payload: json!({}),
                    runner_id: None,
                    resource_ai_agent_id: None,
                    cluster_identifier: None,
                    resource_identifier: None,
                    external_mcp_server_id: None,
                    secret_variable_names: Vec::new(),
                    claim_timeout_ms: None,
                    timeout_in_ms: 5_000,
                    continue_on_error: false,
                    order: Some(1),
                    require_approval_before_running: false,
                    require_approval: false,
                },
            ],
            next_scheduled_run_at: None,
            schedule_interval_secs: None,
        })
        .await?;
    let (st_wh_read, wh_read) = send_json(
        &router,
        Method::POST,
        &format!("/runbook/webhook-secret/{wh_rb_id}"),
        &[("authorization", &auth_header), ("x-project-id", &proj_str)],
        json!({}),
    )
    .await?;
    assert_eq!(st_wh_read, StatusCode::OK, "wh read: {wh_read}");
    let generated_key = wh_read["secretKey"]
        .as_str()
        .ok_or("expected generated secretKey")?
        .to_string();

    let (st_wh_reset, wh_reset) = send_json(
        &router,
        Method::POST,
        &format!("/runbook/webhook-secret/{wh_rb_id}/reset"),
        &[("authorization", &auth_header), ("x-project-id", &proj_str)],
        json!({}),
    )
    .await?;
    assert_eq!(st_wh_reset, StatusCode::OK);
    let rotated_key = wh_reset["secretKey"]
        .as_str()
        .ok_or("expected rotated secretKey")?
        .to_string();
    assert_ne!(generated_key, rotated_key);

    // GET /runbook/webhook/{id}/{key} -> 405 Method Not Allowed
    let (st_wh_get, _) = send_json(
        &router,
        Method::GET,
        &format!("/runbook/webhook/{wh_rb_id}/{rotated_key}"),
        &[],
        Value::Null,
    )
    .await?;
    assert_eq!(st_wh_get, StatusCode::METHOD_NOT_ALLOWED);

    // Start manual runbook, run to pause, then exercise complete/skip HTTP routes (bad UUID 400, unknown step 404, skip m1 200, run, complete m2 200)
    let (st_ms_start, ms_start) = send_json(
        &router,
        Method::POST,
        &format!("/runbook/run/{wh_rb_id}"),
        &[("authorization", &auth_header), ("x-project-id", &proj_str)],
        json!({}),
    )
    .await?;
    assert_eq!(st_ms_start, StatusCode::OK);
    let ms_exec_id = Uuid::parse_str(
        ms_start["runbookExecutionId"]
            .as_str()
            .ok_or("expected ms exec id")?,
    )?;
    let paused_m1 = pg_state
        .engine()
        .run_execution(ms_exec_id, Utc::now())
        .await?;
    store.upsert_execution(&paused_m1).await?;

    let (st_bad_euuid, _) = send_json(
        &router,
        Method::POST,
        "/runbook/execution/not-a-uuid/step/m1/complete",
        &[("authorization", &auth_header), ("x-project-id", &proj_str)],
        json!({}),
    )
    .await?;
    assert_eq!(st_bad_euuid, StatusCode::BAD_REQUEST);

    let (st_no_step, _) = send_json(
        &router,
        Method::POST,
        &format!("/runbook/execution/{ms_exec_id}/step/nope/complete"),
        &[("authorization", &auth_header), ("x-project-id", &proj_str)],
        json!({}),
    )
    .await?;
    assert_eq!(st_no_step, StatusCode::NOT_FOUND);

    let (st_skip_m1, _) = send_json(
        &router,
        Method::POST,
        &format!("/runbook/execution/{ms_exec_id}/step/m1/skip"),
        &[("authorization", &auth_header), ("x-project-id", &proj_str)],
        json!({ "reason": "skip m1" }),
    )
    .await?;
    assert_eq!(st_skip_m1, StatusCode::OK);

    let paused_m2 = pg_state
        .engine()
        .run_execution(ms_exec_id, Utc::now())
        .await?;
    store.upsert_execution(&paused_m2).await?;
    let (st_comp_m2, _) = send_json(
        &router,
        Method::POST,
        &format!("/runbook/execution/{ms_exec_id}/step/m2/complete"),
        &[("authorization", &auth_header), ("x-project-id", &proj_str)],
        json!({ "notes": "done m2" }),
    )
    .await?;
    assert_eq!(st_comp_m2, StatusCode::OK);

    // Operator start with missing linked incident -> 422 OTHER_PROJECT_MESSAGE
    let (st_bad_inc, _) = send_json(
        &router,
        Method::POST,
        &format!("/runbook/run/{wh_rb_id}"),
        &[("authorization", &auth_header), ("x-project-id", &proj_str)],
        json!({ "incidentId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(st_bad_inc, StatusCode::UNPROCESSABLE_ENTITY);

    Ok(())
}

// ============================================================================
// 3. `RunnerOtlpExporter` & `RunnerIngestClient::register_kubernetes_agent`
// ============================================================================

#[tokio::test]
async fn runner_otlp_exporter_and_legacy_k8s_registration_cover_all_signals_and_errors(
) -> TestResult {
    let fail_otlp = Arc::new(AtomicBool::new(false));
    let otlp_hits = Arc::new(AtomicUsize::new(0));
    let reg_step = Arc::new(AtomicUsize::new(0));

    let fail_flag = Arc::clone(&fail_otlp);
    let hits_flag = Arc::clone(&otlp_hits);
    let reg_counter = Arc::clone(&reg_step);

    let app = Router::new()
        .route(
            "/otlp/v1/metrics",
            post({
                let f = Arc::clone(&fail_flag);
                let h = Arc::clone(&hits_flag);
                move || {
                    let f = Arc::clone(&f);
                    let h = Arc::clone(&h);
                    async move {
                        h.fetch_add(1, Ordering::Relaxed);
                        if f.load(Ordering::Relaxed) {
                            StatusCode::INTERNAL_SERVER_ERROR
                        } else {
                            StatusCode::OK
                        }
                    }
                }
            }),
        )
        .route(
            "/otlp/v1/traces",
            post({
                let f = Arc::clone(&fail_flag);
                let h = Arc::clone(&hits_flag);
                move || {
                    let f = Arc::clone(&f);
                    let h = Arc::clone(&h);
                    async move {
                        h.fetch_add(1, Ordering::Relaxed);
                        if f.load(Ordering::Relaxed) {
                            StatusCode::INTERNAL_SERVER_ERROR
                        } else {
                            StatusCode::OK
                        }
                    }
                }
            }),
        )
        .route(
            "/otlp/v1/logs",
            post({
                let f = Arc::clone(&fail_flag);
                let h = Arc::clone(&hits_flag);
                move || {
                    let f = Arc::clone(&f);
                    let h = Arc::clone(&h);
                    async move {
                        h.fetch_add(1, Ordering::Relaxed);
                        if f.load(Ordering::Relaxed) {
                            StatusCode::INTERNAL_SERVER_ERROR
                        } else {
                            StatusCode::OK
                        }
                    }
                }
            }),
        )
        .route(
            "/runner-ingest/register-kubernetes-agent",
            post(move || {
                let c = Arc::clone(&reg_counter);
                async move {
                    match c.fetch_add(1, Ordering::Relaxed) {
                        0 => (
                            StatusCode::TOO_MANY_REQUESTS,
                            [("retry-after", "2")],
                            Json(json!({
                                "message": "rate limited for key my-super-secret-ingest-key",
                                "reason": "rate_limited"
                            })),
                        ),
                        1 => (
                            StatusCode::OK,
                            [("retry-after", "0")],
                            Json(json!({ "runnerKey": "rk-1" })),
                        ),
                        2 => (
                            StatusCode::OK,
                            [("retry-after", "0")],
                            Json(json!({ "runnerId": Uuid::new_v4().to_string() })),
                        ),
                        _ => (
                            StatusCode::OK,
                            [("retry-after", "0")],
                            Json(json!({
                                "runnerId": Uuid::new_v4().to_string(),
                                "runnerKey": "issued-secret-runner-key",
                                "bindingState": "first_bind",
                                "capabilities": {
                                    "canRunRunbooks": false,
                                    "canRunCodeFixes": false,
                                    "canRunAiCommands": true
                                }
                            })),
                        ),
                    }
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // 1. RunnerOtlpExporter: disabled -> None, enabled -> metrics/traces/logs + delta + sample_ratio + flush_collector + errors
    let mut disabled_env = EnvSource::new();
    disabled_env.set("DISABLE_TELEMETRY", "true");
    let disabled_cfg = RunnerConfig::from_env(&disabled_env)?;
    let (roots, _) = disabled_cfg.trust_roots();
    assert!(RunnerOtlpExporter::from_config(&disabled_cfg, &roots).is_none());

    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", &base_url);
    env.set(
        "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
        format!("{base_url}/otlp"),
    );
    env.set(
        "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
        "x-oneuptime-token=secret-otlp-tok",
    );
    env.set("OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE", "delta");
    env.set("OPENTELEMETRY_TRACES_SAMPLE_RATIO", "1.0");
    env.set("ONEUPTIME_RUNNER_POD_NAMESPACE", "monitoring");
    env.set("ONEUPTIME_KUBERNETES_AGENT_CHART_VERSION", "14.0.8");
    let mut cfg = RunnerConfig::from_env(&env)?;
    cfg.otlp_metrics_delta = true;
    let exporter = RunnerOtlpExporter::from_config(&cfg, &roots).ok_or("expected otlp exporter")?;
    assert!(!format!("{exporter:?}").contains("secret-otlp-tok"));
    assert!(exporter.exports_metrics());
    assert!(exporter.exports_traces());
    assert!(exporter.exports_logs());
    assert!(exporter.metric_export_interval() > Duration::ZERO);
    assert!(exporter.metrics_url().ends_with("/v1/metrics"));
    assert!(exporter.traces_url().ends_with("/v1/traces"));
    assert!(exporter.logs_url().ends_with("/v1/logs"));

    let metrics = RunnerMetricsState::new(RunnerCapabilitySet::default(), None);
    exporter.export_metrics_once(&metrics, 12.5).await?;
    exporter
        .export_job_span(
            "runbook",
            "bash",
            "job-1",
            "success",
            None,
            Utc::now() - ChronoDuration::seconds(1),
            Utc::now(),
        )
        .await?;
    exporter
        .export_job_span(
            "runbook",
            "bash",
            "job-2",
            "error",
            Some("boom"),
            Utc::now() - ChronoDuration::seconds(1),
            Utc::now(),
        )
        .await?;
    exporter.export_log_records(&[]).await?;
    exporter
        .export_log_event(9, "INFO", "hello runner", &[("k", "v")])
        .await?;

    // Flush collector with real logs + spans (200 OK)
    let collector = OwnTelemetryCollector::new();
    collector.configure(true, true, false, 1.0);
    collector.push_log(OtlpLogRecord {
        time_unix_nano: "1000".to_string(),
        severity_number: 9,
        severity_text: "INFO",
        body: "buffered log".to_string(),
        attributes: vec![("a".to_string(), "b".to_string())],
        trace_id: None,
        span_id: None,
    });
    collector.push_span(OtlpSpanRecord {
        trace_id: "0123456789abcdef0123456789abcdef".to_string(),
        span_id: "0123456789abcdef".to_string(),
        parent_span_id: None,
        name: "test.span".to_string(),
        kind: 1,
        start_time_unix_nano: "1000".to_string(),
        end_time_unix_nano: "2000".to_string(),
        attributes: vec![],
        status: OtlpSpanStatus::Ok,
    });
    exporter.flush_collector(&collector).await?;
    assert!(otlp_hits.load(Ordering::Relaxed) >= 6);

    // HTTP 500 error paths across metrics, traces, logs, and collector flush
    fail_otlp.store(true, Ordering::Relaxed);
    assert!(exporter.export_metrics_once(&metrics, 15.0).await.is_err());
    assert!(exporter
        .export_job_span(
            "runbook",
            "bash",
            "j3",
            "success",
            None,
            Utc::now(),
            Utc::now()
        )
        .await
        .is_err());
    assert!(exporter
        .export_log_event(17, "ERROR", "fail", &[])
        .await
        .is_err());
    collector.push_span(OtlpSpanRecord {
        trace_id: "0123456789abcdef0123456789abcdef".to_string(),
        span_id: "fedcba9876543210".to_string(),
        parent_span_id: None,
        name: "err.span".to_string(),
        kind: 1,
        start_time_unix_nano: "1000".to_string(),
        end_time_unix_nano: "2000".to_string(),
        attributes: vec![],
        status: OtlpSpanStatus::Error("bad".to_string()),
    });
    assert!(exporter.flush_collector(&collector).await.is_err());

    // Sample ratio 0.0 skips traces without calling HTTP
    let mut zero_cfg = cfg.clone();
    zero_cfg.otlp_traces_sample_ratio = 0.0;
    zero_cfg.otlp_export_metrics = false;
    zero_cfg.otlp_export_logs = false;
    let zero_exp = RunnerOtlpExporter::from_config(&zero_cfg, &roots).ok_or("expected zero exp")?;
    zero_exp.export_metrics_once(&metrics, 1.0).await?;
    zero_exp
        .export_job_span(
            "runbook",
            "bash",
            "j4",
            "success",
            None,
            Utc::now(),
            Utc::now(),
        )
        .await?;
    zero_exp.export_log_event(9, "INFO", "skip", &[]).await?;

    // 2. RunnerIngestClient::register_kubernetes_agent error, missing fields, redaction, and success
    assert!(RunnerIngestClient::register_kubernetes_agent(
        &base_url,
        "eks-1",
        "bad\nheader",
        &cfg,
        None,
        Some(&roots)
    )
    .await
    .is_err());

    let rate_err = RunnerIngestClient::register_kubernetes_agent(
        &base_url,
        "eks-1",
        "my-super-secret-ingest-key",
        &cfg,
        Some("prev-k"),
        Some(&roots),
    )
    .await
    .err()
    .ok_or("expected 429 err")?;
    assert_eq!(rate_err.status, Some(429));
    assert_eq!(rate_err.reason.as_deref(), Some("rate_limited"));
    assert!(rate_err.retry_after.is_some());
    assert!(!rate_err.message.contains("my-super-secret-ingest-key"));

    assert!(RunnerIngestClient::register_kubernetes_agent(
        &base_url,
        "eks-1",
        "tok",
        &cfg,
        None,
        Some(&roots)
    )
    .await
    .is_err());
    assert!(RunnerIngestClient::register_kubernetes_agent(
        &base_url,
        "eks-1",
        "tok",
        &cfg,
        None,
        Some(&roots)
    )
    .await
    .is_err());
    let ok_reg = RunnerIngestClient::register_kubernetes_agent(
        &base_url,
        "eks-1",
        "tok",
        &cfg,
        Some("prev-rk"),
        Some(&roots),
    )
    .await
    .map_err(|e| e.message)?;
    assert_eq!(ok_reg.binding_state.as_deref(), Some("first_bind"));
    assert!(!format!("{ok_reg:?}").contains("issued-secret-runner-key"));

    Ok(())
}

// ============================================================================
// 4. `RunnerRuntime::run_until` covering Prometheus, OTLP, profiling warning,
//    heartbeat/claim error -> recovery, job span/log export, & legacy k8s mode
// ============================================================================

#[tokio::test]
async fn runner_runtime_covers_prometheus_otlp_recovery_job_export_and_legacy_k8s_mode(
) -> TestResult {
    let hb_count = Arc::new(AtomicUsize::new(0));
    let claim_count = Arc::new(AtomicUsize::new(0));
    let result_count = Arc::new(AtomicUsize::new(0));
    let disconnect_count = Arc::new(AtomicUsize::new(0));
    let otlp_count = Arc::new(AtomicUsize::new(0));
    let reg_attempts = Arc::new(AtomicUsize::new(0));
    let code_fix_polls = Arc::new(AtomicUsize::new(0));

    let app = Router::new()
        .route(
            "/runner-ingest/heartbeat",
            post({
                let c = Arc::clone(&hb_count);
                move || {
                    let c = Arc::clone(&c);
                    async move {
                        let n = c.fetch_add(1, Ordering::Relaxed);
                        if n == 0 {
                            (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                Json(json!({ "message": "temporary hb outage" })),
                            )
                        } else if n == 1 {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "status": "ok",
                                    "isGlobalRunner": false,
                                    "capabilities": {
                                        "canRunRunbooks": true,
                                        "canRunCodeFixes": true,
                                        "canRunAiCommands": true
                                    }
                                })),
                            )
                        } else {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "status": "ok",
                                    "isGlobalRunner": true,
                                    "capabilities": {
                                        "canRunRunbooks": true,
                                        "canRunCodeFixes": false,
                                        "canRunAiCommands": false
                                    }
                                })),
                            )
                        }
                    }
                }
            }),
        )
        .route(
            "/runner-ingest/claim-next-job",
            post({
                let c = Arc::clone(&claim_count);
                move || {
                    let c = Arc::clone(&c);
                    async move {
                        match c.fetch_add(1, Ordering::Relaxed) {
                            0 => (
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(json!({ "message": "claim outage", "retryAfterSeconds": 0 })),
                            ),
                            1 => (
                                StatusCode::OK,
                                Json(json!({
                                    "job": {
                                        "jobId": Uuid::new_v4().to_string(),
                                        "origin": "Runbook",
                                        "stepId": "ok-bash",
                                        "stepType": "Bash",
                                        "script": "echo runner-ok",
                                        "payload": {},
                                        "timeoutInMs": 5000
                                    }
                                })),
                            ),
                            2 => (
                                StatusCode::OK,
                                Json(json!({
                                    "job": {
                                        "jobId": Uuid::new_v4().to_string(),
                                        "origin": "Runbook",
                                        "stepId": "fail-bash",
                                        "stepType": "Bash",
                                        "script": "exit 1",
                                        "payload": {},
                                        "timeoutInMs": 5000
                                    }
                                })),
                            ),
                            _ => (StatusCode::OK, Json(json!({ "job": null }))),
                        }
                    }
                }
            }),
        )
        .route(
            "/runner-ingest/job/{job_id}/result",
            post({
                let c = Arc::clone(&result_count);
                move || {
                    let c = Arc::clone(&c);
                    async move {
                        c.fetch_add(1, Ordering::Relaxed);
                        (StatusCode::OK, Json(json!({ "accepted": true })))
                    }
                }
            }),
        )
        .route(
            "/runner-ingest/disconnect",
            post({
                let c = Arc::clone(&disconnect_count);
                move || {
                    let c = Arc::clone(&c);
                    async move {
                        c.fetch_add(1, Ordering::Relaxed);
                        (StatusCode::OK, Json(json!({ "status": "ok" })))
                    }
                }
            }),
        )
        .route(
            "/api/ai-agent-task/get-pending-task",
            post({
                let c = Arc::clone(&code_fix_polls);
                move || {
                    let c = Arc::clone(&c);
                    async move {
                        if c.fetch_add(1, Ordering::Relaxed) == 0 {
                            (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                Json(json!({ "message": "cf err" })),
                            )
                        } else {
                            (StatusCode::OK, Json(json!({ "task": null })))
                        }
                    }
                }
            }),
        )
        .route(
            "/runner-ingest/register-kubernetes-agent",
            post({
                let c = Arc::clone(&reg_attempts);
                move || {
                    let c = Arc::clone(&c);
                    async move {
                        if c.fetch_add(1, Ordering::Relaxed) == 0 {
                            (
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(json!({
                                    "message": "try again",
                                    "retryAfterSeconds": 0.05
                                })),
                            )
                        } else {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "runnerId": Uuid::new_v4().to_string(),
                                    "runnerKey": "legacy-k8s-issued-key",
                                    "bindingState": "first_bind",
                                    "capabilities": {
                                        "canRunRunbooks": false,
                                        "canRunCodeFixes": false,
                                        "canRunAiCommands": true
                                    }
                                })),
                            )
                        }
                    }
                }
            }),
        )
        .route(
            "/otlp/v1/metrics",
            post({
                let c = Arc::clone(&otlp_count);
                move || {
                    let c = Arc::clone(&c);
                    async move {
                        c.fetch_add(1, Ordering::Relaxed);
                        StatusCode::OK
                    }
                }
            }),
        )
        .route(
            "/otlp/v1/traces",
            post({
                let c = Arc::clone(&otlp_count);
                move || {
                    let c = Arc::clone(&c);
                    async move {
                        c.fetch_add(1, Ordering::Relaxed);
                        StatusCode::OK
                    }
                }
            }),
        )
        .route(
            "/otlp/v1/logs",
            post({
                let c = Arc::clone(&otlp_count);
                move || {
                    let c = Arc::clone(&c);
                    async move {
                        c.fetch_add(1, Ordering::Relaxed);
                        StatusCode::OK
                    }
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // Run 1: Static runner with Prometheus + OTLP + collector + profiling warning + heartbeat/claim recovery + job OTLP spans
    let tmp = TempDir::new()?;
    let metrics_port = free_port()?;
    let prom_port = free_port()?;
    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", &base_url);
    env.set("ONEUPTIME_RUNNER_ID", Uuid::new_v4().to_string());
    env.set("ONEUPTIME_RUNNER_KEY", "static-runner-secret");
    env.set("PORT", metrics_port.to_string());
    env.set("OPENTELEMETRY_PROMETHEUS_PORT", prom_port.to_string());
    env.set("OPENTELEMETRY_PROMETHEUS_HOST", "127.0.0.1");
    env.set(
        "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
        format!("{base_url}/otlp"),
    );
    env.set(
        "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
        "x-oneuptime-token=otlp-key",
    );
    env.set("OTEL_METRIC_EXPORT_INTERVAL", "100");
    env.set("OPENTELEMETRY_TRACES_SAMPLE_RATIO", "1.0");
    env.set("ONEUPTIME_RUNNER_ENABLE_CODE_FIXES", "true");
    let mut cfg = RunnerConfig::from_env(&env)?;
    cfg.temp_dir = tmp.path().to_path_buf();
    cfg.heartbeat_interval_ms = 60;
    cfg.poll_interval_ms = 100;
    cfg.otlp_metric_export_interval_ms = 100;
    cfg.profiling.enabled = true;
    cfg.profiling.server_address = Some("http://pyroscope.internal:4040".to_string());

    let collector = OwnTelemetryCollector::new();
    collector.configure(true, true, false, 1.0);
    collector.push_log(OtlpLogRecord {
        time_unix_nano: "1000".to_string(),
        severity_number: 9,
        severity_text: "INFO",
        body: "runtime startup".to_string(),
        attributes: vec![],
        trace_id: None,
        span_id: None,
    });

    let runtime = RunnerRuntime::from_config(cfg)?
        .with_telemetry_collector(collector)
        .with_code_fix_poll_interval(Duration::from_millis(50));
    let (tx, rx) = watch::channel(false);
    let handle = tokio::spawn(runtime.run_until(rx));

    // Wait until both bash jobs have reported results and at least 2 heartbeats occurred
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    while tokio::time::Instant::now() < deadline {
        if result_count.load(Ordering::Relaxed) >= 2 && hb_count.load(Ordering::Relaxed) >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    // Scrape the live Prometheus /metrics endpoint!
    let prom_body = reqwest::get(format!("http://127.0.0.1:{prom_port}/metrics"))
        .await?
        .text()
        .await?;
    assert!(prom_body.contains("oneuptime_runner_active_jobs"));
    assert!(prom_body.contains("oneuptime_runner_jobs_completed_total"));

    let _ = tx.send(true);
    let res = tokio::time::timeout(Duration::from_secs(5), handle).await??;
    assert!(res.is_ok());
    assert!(result_count.load(Ordering::Relaxed) >= 2);
    assert!(disconnect_count.load(Ordering::Relaxed) >= 1);
    assert!(otlp_count.load(Ordering::Relaxed) >= 2);

    // Run 2: Legacy KubernetesAgent registration mode (first 503 with retryAfter -> then 200 -> shutdown!)
    let mut k8s_env = EnvSource::new();
    k8s_env.set("ONEUPTIME_URL", &base_url);
    k8s_env.set("ONEUPTIME_KUBERNETES_AGENT_MODE", "true");
    k8s_env.set("ONEUPTIME_KUBERNETES_CLUSTER_NAME", "legacy-runtime-eks");
    k8s_env.set("ONEUPTIME_INGESTION_KEY", "legacy-ingest-key");
    k8s_env.set("PORT", free_port()?.to_string());
    let mut k8s_cfg = RunnerConfig::from_env(&k8s_env)?;
    k8s_cfg.temp_dir = tmp.path().to_path_buf();
    k8s_cfg.poll_interval_ms = 100;
    k8s_cfg.heartbeat_interval_ms = 100;
    let k8s_runtime = RunnerRuntime::from_config(k8s_cfg)?;
    let (ktx, krx) = watch::channel(false);
    let khandle = tokio::spawn(k8s_runtime.run_until(krx));

    let kdeadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < kdeadline {
        if reg_attempts.load(Ordering::Relaxed) >= 2 {
            tokio::time::sleep(Duration::from_millis(80)).await;
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let _ = ktx.send(true);
    let kres = tokio::time::timeout(Duration::from_secs(5), khandle).await??;
    assert!(kres.is_ok());
    assert!(reg_attempts.load(Ordering::Relaxed) >= 2);

    // Run 3: Prometheus bind-error warning + OTLP periodic failure -> recovery + failing code-fix task span export!
    let fail_metrics_hits = Arc::new(AtomicUsize::new(0));
    let cf_task_served = Arc::new(AtomicBool::new(false));
    let cf_status_updates = Arc::new(AtomicUsize::new(0));
    let err_app = Router::new()
        .route(
            "/runner-ingest/heartbeat",
            post(|| async {
                (
                    StatusCode::OK,
                    Json(json!({
                        "status": "ok",
                        "isGlobalRunner": false,
                        "capabilities": {
                            "canRunRunbooks": false,
                            "canRunCodeFixes": true,
                            "canRunAiCommands": false
                        }
                    })),
                )
            }),
        )
        .route(
            "/runner-ingest/disconnect",
            post(|| async { (StatusCode::OK, Json(json!({ "status": "ok" }))) }),
        )
        .route(
            "/api/ai-agent-task/get-pending-task",
            post({
                let served = Arc::clone(&cf_task_served);
                move || {
                    let served = Arc::clone(&served);
                    async move {
                        if !served.swap(true, Ordering::Relaxed) {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "task": {
                                        "_id": Uuid::new_v4().to_string(),
                                        "taskType": "FixException"
                                    }
                                })),
                            )
                        } else {
                            (StatusCode::OK, Json(json!({ "task": null })))
                        }
                    }
                }
            }),
        )
        .route(
            "/api/ai-agent-task/update-task-status",
            post({
                let updates = Arc::clone(&cf_status_updates);
                move || {
                    let updates = Arc::clone(&updates);
                    async move {
                        updates.fetch_add(1, Ordering::Relaxed);
                        (StatusCode::OK, Json(json!({ "status": "ok" })))
                    }
                }
            }),
        )
        .route(
            "/api/ai-agent-data/get-exception-details",
            post(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "message": "details unavailable" })),
                )
            }),
        )
        .route(
            "/otlp/v1/metrics",
            post({
                let hits = Arc::clone(&fail_metrics_hits);
                move || {
                    let hits = Arc::clone(&hits);
                    async move {
                        if hits.fetch_add(1, Ordering::Relaxed) == 0 {
                            StatusCode::INTERNAL_SERVER_ERROR
                        } else {
                            StatusCode::OK
                        }
                    }
                }
            }),
        )
        .route(
            "/otlp/v1/traces",
            post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .route(
            "/otlp/v1/logs",
            post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .route(
            "/runner-ingest/register-kubernetes-agent",
            post(|| async {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({ "message": "down", "retryAfterSeconds": 10 })),
                )
            }),
        );

    let err_listener = TcpListener::bind("127.0.0.1:0").await?;
    let err_url = format!("http://{}", err_listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(err_listener, err_app).await;
    });

    // Hold a TCP listener on `occupied_prom_port` so Prometheus bind fails cleanly with a warning!
    let occupied_prom = TcpListener::bind("127.0.0.1:0").await?;
    let occupied_prom_port = occupied_prom.local_addr()?.port();

    let mut env3 = EnvSource::new();
    env3.set("ONEUPTIME_URL", &err_url);
    env3.set("ONEUPTIME_RUNNER_ID", Uuid::new_v4().to_string());
    env3.set("ONEUPTIME_RUNNER_KEY", "err-runner-secret");
    env3.set("PORT", free_port()?.to_string());
    env3.set(
        "OPENTELEMETRY_PROMETHEUS_PORT",
        occupied_prom_port.to_string(),
    );
    env3.set("OPENTELEMETRY_PROMETHEUS_HOST", "127.0.0.1");
    env3.set(
        "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
        format!("{err_url}/otlp"),
    );
    env3.set(
        "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
        "x-oneuptime-token=tok",
    );
    env3.set("ONEUPTIME_RUNNER_ENABLE_CODE_FIXES", "true");
    let mut cfg3 = RunnerConfig::from_env(&env3)?;
    cfg3.temp_dir = tmp.path().to_path_buf();
    cfg3.heartbeat_interval_ms = 40;
    cfg3.poll_interval_ms = 50;
    cfg3.otlp_metric_export_interval_ms = 40;
    let coll3 = OwnTelemetryCollector::new();
    coll3.configure(true, true, false, 1.0);
    coll3.push_log(OtlpLogRecord {
        time_unix_nano: "1".to_string(),
        severity_number: 13,
        severity_text: "WARN",
        body: "flush err test".to_string(),
        attributes: vec![],
        trace_id: None,
        span_id: None,
    });
    let rt3 = RunnerRuntime::from_config(cfg3)?
        .with_telemetry_collector(coll3)
        .with_code_fix_poll_interval(Duration::from_millis(35));
    let (tx3, rx3) = watch::channel(false);
    let h3 = tokio::spawn(rt3.run_until(rx3));
    let dl3 = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < dl3 {
        if fail_metrics_hits.load(Ordering::Relaxed) >= 2
            && cf_status_updates.load(Ordering::Relaxed) >= 1
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let _ = tx3.send(true);
    let r3 = tokio::time::timeout(Duration::from_secs(5), h3).await??;
    assert!(r3.is_ok());
    drop(occupied_prom);

    // Run 4: Legacy KubernetesAgent registration interrupted by shutdown before registration succeeds!
    let mut env4 = EnvSource::new();
    env4.set("ONEUPTIME_URL", &err_url);
    env4.set("ONEUPTIME_KUBERNETES_AGENT_MODE", "true");
    env4.set("ONEUPTIME_KUBERNETES_CLUSTER_NAME", "cancelled-reg-eks");
    env4.set("ONEUPTIME_INGESTION_KEY", "legacy-ingest-key-4");
    env4.set("PORT", free_port()?.to_string());
    let mut cfg4 = RunnerConfig::from_env(&env4)?;
    cfg4.temp_dir = tmp.path().to_path_buf();
    let rt4 = RunnerRuntime::from_config(cfg4)?;
    let (tx4, rx4) = watch::channel(false);
    let h4 = tokio::spawn(rt4.run_until(rx4));
    tokio::time::sleep(Duration::from_millis(80)).await;
    let _ = tx4.send(true);
    let r4 = tokio::time::timeout(Duration::from_secs(5), h4).await??;
    assert!(r4.is_ok());

    // Keep BTreeMap import check clean if needed
    let _ = BTreeMap::<String, String>::new();

    Ok(())
}

// ============================================================================
// 5. PostgreSQL outage fail-closed resilience across server_api & engine
// ============================================================================

#[tokio::test]
async fn pg_outage_fails_closed_across_ingress_operator_and_engine_paths() -> TestResult {
    let Some((_db, pool)) = pg_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project_id = seed_project(&pool, true).await?;
    let store = Arc::new(PgRunbookStore::new(pool.clone()));

    let auth = Arc::new(InMemoryAuthResolver::new("outage-jwt-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let admin_id = Uuid::new_v4();
    auth.set_user_global_permissions(
        admin_id.to_string().as_str(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["User".to_owned()],
        },
    );
    auth.set_user_tenant_permissions(
        admin_id.to_string().as_str(),
        project_id.to_string().as_str(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        Vec::new(),
    );
    let admin_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: admin_id.to_string(),
        session_id: Some("sess-outage".to_string()),
        is_master_admin: true,
        exp: Some((Utc::now() + ChronoDuration::hours(1)).timestamp()),
    })?;
    let auth_hdr = format!("Bearer {admin_jwt}");
    let proj_str = project_id.to_string();

    let pg_state = PgRunbookServerState::with_store(
        Arc::clone(&store),
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        Some(auth),
        None,
        format!("outage-rl-{}:", Uuid::new_v4().simple()),
        Arc::new(LocalCacheBackend::new(32)),
    );
    let state = pg_state.server_state();
    let router = pg_state.router();

    // Seed in-memory credentials & entities BEFORE closing the PG pool so auth succeeds and
    // each handler hits its PostgreSQL read/write path and must fail closed!
    let ingest_key = "outage-mem-ingest-key";
    state.add_telemetry_ingest_key(ingest_key, project_id);

    let k8s_id = Uuid::new_v4();
    let k8s_key = "outage-k8s-key";
    state.upsert_kubernetes_ai_agent(RegisteredKubernetesAiAgent {
        id: k8s_id,
        project_id,
        cluster_identifier: "outage-eks".to_string(),
        key: sha256_hex(k8s_key),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(Utc::now()),
        version: Some("18.8.0".to_string()),
    });

    let res_id = Uuid::new_v4();
    let res_key = "outage-res-key";
    state.upsert_resource_ai_agent(RegisteredResourceAiAgent {
        id: res_id,
        project_id,
        resource_type: "Host".to_string(),
        resource_identifier: "outage-host".to_string(),
        resource_name: "outage-host".to_string(),
        key: sha256_hex(res_key),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(Utc::now()),
        version: Some("18.8.0".to_string()),
    });

    let runner_id = Uuid::new_v4();
    let runner_key = "outage-runner-key";
    state.upsert_runner(RegisteredRunner {
        id: runner_id,
        project_id: Some(project_id),
        key: runner_key.to_string(),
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
    });

    let rb_id = Uuid::new_v4();
    let rb = Runbook {
        id: rb_id,
        project_id,
        name: "Outage RB".to_string(),
        is_enabled: true,
        is_webhook_enabled: true,
        webhook_secret_key: None,
        steps: vec![
            RunbookStep {
                id: "b1".to_string(),
                name: "Bash".to_string(),
                step_type: RunbookStepType::Bash,
                script: "echo hi".to_string(),
                payload: json!({}),
                runner_id: None,
                resource_ai_agent_id: None,
                cluster_identifier: None,
                resource_identifier: None,
                external_mcp_server_id: None,
                secret_variable_names: Vec::new(),
                claim_timeout_ms: None,
                timeout_in_ms: 5_000,
                continue_on_error: true,
                order: Some(0),
                require_approval_before_running: false,
                require_approval: false,
            },
            RunbookStep {
                id: "b2".to_string(),
                name: "BashStop".to_string(),
                step_type: RunbookStepType::Bash,
                script: "echo stop".to_string(),
                payload: json!({}),
                runner_id: None,
                resource_ai_agent_id: None,
                cluster_identifier: None,
                resource_identifier: None,
                external_mcp_server_id: None,
                secret_variable_names: Vec::new(),
                claim_timeout_ms: None,
                timeout_in_ms: 5_000,
                continue_on_error: false,
                order: Some(1),
                require_approval_before_running: false,
                require_approval: false,
            },
        ],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    };
    store.upsert_runbook(&rb).await?;
    pg_state.engine().upsert_runbook(rb);
    let exec = pg_state
        .engine()
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb_id,
                project_id,
                trigger_type: RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            Utc::now(),
        )
        .await?;

    // Close the PostgreSQL pool to simulate a database outage!
    pool.close().await;

    let job_id = Uuid::new_v4();

    // 1. Kubernetes AI Agent ingress under PG outage
    let (st, _) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/register",
        &[("x-oneuptime-token", ingest_key)],
        json!({ "clusterName": "outage-eks" }),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/heartbeat",
        &[],
        json!({ "agentId": k8s_id, "agentKey": k8s_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/claim-next-job",
        &[],
        json!({ "agentId": k8s_id, "agentKey": k8s_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = send_json(
        &router,
        Method::POST,
        &format!("/kubernetes-ai-agent-ingest/job/{job_id}/heartbeat"),
        &[],
        json!({ "agentId": k8s_id, "agentKey": k8s_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = send_json(
        &router,
        Method::POST,
        &format!("/kubernetes-ai-agent-ingest/job/{job_id}/result"),
        &[],
        json!({ "agentId": k8s_id, "agentKey": k8s_key, "success": true, "output": "x" }),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = send_json(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/disconnect",
        &[],
        json!({ "agentId": k8s_id, "agentKey": k8s_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 2. Resource AI Agent ingress under PG outage
    let (st, _) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/register",
        &[("x-oneuptime-token", ingest_key)],
        json!({ "resourceType": "Host", "resourceIdentifier": "outage-host" }),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/heartbeat",
        &[],
        json!({ "agentId": res_id, "agentKey": res_key, "posture": { "readOnly": true } }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/claim-next-job",
        &[],
        json!({ "agentId": res_id, "agentKey": res_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = send_json(
        &router,
        Method::POST,
        &format!("/resource-ai-agent-ingest/job/{job_id}/heartbeat"),
        &[],
        json!({ "agentId": res_id, "agentKey": res_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = send_json(
        &router,
        Method::POST,
        &format!("/resource-ai-agent-ingest/job/{job_id}/result"),
        &[],
        json!({ "agentId": res_id, "agentKey": res_key, "success": true, "output": "x" }),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = send_json(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/disconnect",
        &[],
        json!({ "agentId": res_id, "agentKey": res_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 3. Runner ingress & legacy register-kubernetes-agent under PG outage
    let (st, _) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/register-kubernetes-agent",
        &[("x-oneuptime-token", ingest_key)],
        json!({ "clusterName": "outage-legacy-eks" }),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/heartbeat",
        &[],
        json!({ "agentId": runner_id, "agentKey": runner_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/claim-next-job",
        &[],
        json!({ "agentId": runner_id, "agentKey": runner_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = send_json(
        &router,
        Method::POST,
        &format!("/runner-ingest/job/{job_id}/heartbeat"),
        &[],
        json!({ "agentId": runner_id, "agentKey": runner_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = send_json(
        &router,
        Method::POST,
        &format!("/runner-ingest/job/{job_id}/result"),
        &[],
        json!({ "agentId": runner_id, "agentKey": runner_key, "success": true, "output": "x" }),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    let (st, _) = send_json(
        &router,
        Method::POST,
        "/runner-ingest/disconnect",
        &[],
        json!({ "agentId": runner_id, "agentKey": runner_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 4. Operator routes under PG outage fail closed with 500!
    for uri in [
        format!("/runbook/run/{rb_id}"),
        format!("/runbook/execution/{}/cancel", exec.id),
        format!("/runbook/execution/{}/step/b1/complete", exec.id),
        format!("/runbook/webhook-secret/{rb_id}"),
        format!("/runbook/webhook-secret/{rb_id}/reset"),
    ] {
        let (st, _) = send_json(
            &router,
            Method::POST,
            &uri,
            &[("authorization", &auth_hdr), ("x-project-id", &proj_str)],
            json!({}),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::INTERNAL_SERVER_ERROR,
            "expected 500 for {uri}"
        );
    }

    // 5. Engine `run_execution` under PG outage handles `resolve_step_runner` error cleanly (marks Failed, no panic)
    let failed_outage = pg_state.engine().run_execution(exec.id, Utc::now()).await?;
    assert_eq!(failed_outage.status, RunbookExecutionStatus::Failed);

    Ok(())
}
