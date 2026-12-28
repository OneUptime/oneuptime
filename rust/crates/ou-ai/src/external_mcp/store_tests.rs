use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_crypto::encrypt;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map};
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn pg_external_mcp_server_store_covers_decryption_marks_runners_and_proxy_jobs() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let secret = "mcp-store-test-secret";
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: secret.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let store = PgExternalMcpServerStore::new(pool.clone(), Arc::clone(&service), secret, None);
    assert!(format!("{store:?}").contains("PgExternalMcpServerStore"));

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi") VALUES ($1, 1, 'McpStoreProj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("mcpstore-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    assert!(store.is_ai_on(project_id).await?);
    assert!(!store.is_ai_on(Uuid::new_v4()).await?);
    assert!(store
        .server_to_test(Uuid::new_v4(), &InteractionProps::root())
        .await?
        .is_none());

    let enc_token = encrypt("bearer-plain", secret);
    let enc_hdr_val = encrypt("hdr-plain", secret);
    let server_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" (
               "_id", "version", "projectId", "name", "description", "url",
               "authType", "bearerToken", "headers", "toolCallTimeoutInSeconds", "isEnabled"
           ) VALUES ($1, 1, $2, 'Ops MCP', 'Ops tools', 'https://mcp.example.com/mcp',
                     'BearerToken', $3, $4, 45, TRUE)"#,
    )
    .bind(server_id)
    .bind(project_id)
    .bind(&enc_token)
    .bind(json!({"X-Key": enc_hdr_val, "X-Num": 7}))
    .execute(&pool)
    .await?;

    let to_test = store
        .server_to_test(server_id, &InteractionProps::root())
        .await?
        .ok_or("expected server")?;
    assert!(format!("{to_test:?}").contains("StoredMcpServer"));
    assert_eq!(
        to_test
            .headers
            .as_ref()
            .and_then(|h| h.get("X-Key"))
            .and_then(Value::as_str),
        Some("hdr-plain")
    );

    // Encrypted whole-string headers JSON branch
    let whole_enc = encrypt(r#"{"X-Whole":"whole-val"}"#, secret);
    assert_eq!(
        store
            .decrypted_headers(Some(Value::String(whole_enc)))
            .and_then(|v| v.get("X-Whole").and_then(Value::as_str).map(str::to_string)),
        Some("whole-val".to_string())
    );
    assert_eq!(store.decrypted_headers(Some(json!(123))), Some(json!(123)));

    let for_run = store.servers_for_run(project_id).await?;
    assert_eq!(for_run.len(), 1);
    assert_eq!(for_run[0].0.bearer_token.as_deref(), Some("bearer-plain"));
    assert_eq!(for_run[0].1.as_deref(), Some("Ops tools"));

    // Read-only marks
    sqlx::query(
        r#"INSERT INTO "ExternalMcpToolReadOnlyMark" (
               "_id", "version", "projectId", "externalMcpServerId", "toolName", "toolFingerprint"
           ) VALUES ($1, 1, $2, $3, 'get_status', 'fp-123')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(server_id)
    .execute(&pool)
    .await?;
    let marks = store.read_only_marks(server_id).await?;
    assert_eq!(
        marks,
        vec![("get_status".to_string(), "fp-123".to_string())]
    );

    // record_connection update
    let mut upd = Map::new();
    upd.insert("description".to_string(), json!("Updated desc"));
    store.record_connection(server_id, upd).await?;

    // find_runner + insert_mcp_proxy_job + read_runner_job + time_out_runner_job
    assert!(store.find_runner(Uuid::new_v4()).await?.is_none());
    let runner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "canRunRunbooks")
           VALUES ($1, 1, $2, 'Edge Runner', 'edge-runner', 'rk-1', FALSE, TRUE)"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let runner = store
        .find_runner(runner_id)
        .await?
        .ok_or("runner missing")?;
    assert_eq!(runner.name.as_deref(), Some("Edge Runner"));
    assert_eq!(runner.can_run_runbooks, Some(true));

    let job_id = Uuid::new_v4();
    let job = McpProxyJob {
        id: job_id,
        project_id,
        runner_id,
        step_id: "mcp-proxy-list-1".to_string(),
        payload: json!({"op": "list"}),
        timeout_in_ms: 15_000,
        claim_deadline_at: Utc::now() + Duration::seconds(60),
    };
    store.insert_mcp_proxy_job(&job).await?;
    let state = store.read_runner_job(job_id).await?.ok_or("job missing")?;
    assert_eq!(state.status, "Pending");
    assert!(format!("{state:?}").contains("RunnerJobState"));

    let timed_out = store
        .time_out_runner_job(job_id, "Runner offline")
        .await?
        .ok_or("timed out job missing")?;
    assert_eq!(timed_out.status, "TimedOut");
    assert_eq!(timed_out.error_message.as_deref(), Some("Runner offline"));

    Ok(())
}
