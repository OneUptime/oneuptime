use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_crypto::{encrypt, encrypt_with_salt};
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

    let (job_id, run_id) = (Uuid::new_v4(), Uuid::new_v4());
    let job = McpProxyJob {
        id: job_id,
        project_id,
        runner_id,
        ai_run_id: Some(run_id),
        step_id: "mcp-proxy-list-1".to_string(),
        payload: json!({"op": "list"}),
        timeout_in_ms: 15_000,
        claim_deadline_at: Utc::now() + Duration::seconds(60),
    };
    store.insert_mcp_proxy_job(&job).await?;
    let state = store.read_runner_job(job_id).await?.ok_or("job missing")?;
    assert_eq!(state.status, "Pending");
    // Who reads a call is who reads the run it was made for.
    let sent_for: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "aiRunId" FROM "RunnerJob" WHERE "_id" = $1"#)
            .bind(job_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sent_for, Some(run_id));
    assert!(format!("{state:?}").contains("RunnerJobState"));

    let timed_out = store
        .time_out_runner_job(job_id, "Runner offline")
        .await?
        .ok_or("timed out job missing")?;
    assert_eq!(timed_out.status, "TimedOut");
    assert_eq!(timed_out.error_message.as_deref(), Some("Runner offline"));

    // Key rotation and undecryptable ciphertext regression (#21464): values encrypted with the
    // previous secret decrypt cleanly, while undecryptable `enc:v1:...` ciphertexts never pass
    // through as raw bearer tokens, OAuth secrets, or header values.
    let previous_secret = "mcp-store-previous-secret";
    let wrong_secret = "mcp-store-wrong-secret";
    let rotated_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: secret.to_string(),
            previous_encryption_secret: Some(previous_secret.to_string()),
            ..PgServiceConfig::default()
        },
    ));
    let rotated_store = PgExternalMcpServerStore::new(
        pool.clone(),
        Arc::clone(&rotated_service),
        secret,
        Some(previous_secret.to_string()),
    );

    let rotated_server_id = Uuid::new_v4();
    let bad_server_id = Uuid::new_v4();
    let enc_prev_bearer = encrypt_with_salt("prev-bearer-plain", previous_secret, b"mcp-st-1");
    let enc_prev_hdr = encrypt_with_salt("prev-hdr-plain", previous_secret, b"mcp-st-2");
    let enc_wrong_bearer = encrypt_with_salt("unreadable-bearer", wrong_secret, b"mcp-st-3");
    let enc_wrong_oauth = encrypt_with_salt("unreadable-oauth", wrong_secret, b"mcp-st-4");
    let enc_wrong_hdr = encrypt_with_salt("unreadable-hdr", wrong_secret, b"mcp-st-5");

    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" (
               "_id", "version", "projectId", "name", "url",
               "authType", "bearerToken", "headers", "isEnabled"
           ) VALUES ($1, 1, $2, 'Rotated MCP', 'https://rot.example.com/mcp',
                     'BearerToken', $3, $4, TRUE)"#,
    )
    .bind(rotated_server_id)
    .bind(project_id)
    .bind(&enc_prev_bearer)
    .bind(json!({"X-Rotated": enc_prev_hdr}))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" (
               "_id", "version", "projectId", "name", "url",
               "authType", "bearerToken", "oauthClientSecret", "headers", "isEnabled"
           ) VALUES ($1, 1, $2, 'Bad Key MCP', 'https://bad.example.com/mcp',
                     'BearerToken', $3, $4, $5, TRUE)"#,
    )
    .bind(bad_server_id)
    .bind(project_id)
    .bind(&enc_wrong_bearer)
    .bind(&enc_wrong_oauth)
    .bind(json!({"X-Bad": &enc_wrong_hdr, "X-Plain": "ok"}))
    .execute(&pool)
    .await?;

    let rotated_test = rotated_store
        .server_to_test(rotated_server_id, &InteractionProps::root())
        .await?
        .ok_or("expected rotated server")?;
    assert_eq!(
        rotated_test.bearer_token.as_deref(),
        Some("prev-bearer-plain")
    );
    assert_eq!(
        rotated_test
            .headers
            .as_ref()
            .and_then(|h| h.get("X-Rotated"))
            .and_then(Value::as_str),
        Some("prev-hdr-plain")
    );

    let bad_test = rotated_store
        .server_to_test(bad_server_id, &InteractionProps::root())
        .await?
        .ok_or("expected bad-key server")?;
    assert_eq!(bad_test.bearer_token, None);
    assert_eq!(bad_test.oauth_client_secret, None);
    assert_eq!(
        bad_test
            .headers
            .as_ref()
            .and_then(|h| h.get("X-Bad"))
            .and_then(Value::as_str),
        Some("")
    );
    assert_eq!(
        bad_test
            .headers
            .as_ref()
            .and_then(|h| h.get("X-Plain"))
            .and_then(Value::as_str),
        Some("ok")
    );

    let all_for_run = rotated_store.servers_for_run(project_id).await?;
    let bad_run = all_for_run
        .iter()
        .find(|(s, _)| s.id == bad_server_id)
        .map(|(s, _)| s)
        .ok_or("bad-key server missing from servers_for_run")?;
    assert_eq!(bad_run.bearer_token, None);
    assert_eq!(bad_run.oauth_client_secret, None);
    assert_eq!(
        bad_run
            .headers
            .as_ref()
            .and_then(|h| h.get("X-Bad"))
            .and_then(Value::as_str),
        Some("")
    );
    assert_eq!(
        rotated_store.decrypted_headers(Some(Value::String(enc_wrong_hdr))),
        None
    );

    Ok(())
}

/// Somebody gives their own server a ciphertext they have seen as its secret: it goes out as they
/// typed it or not at all, and never as what it is the ciphertext of.
#[tokio::test]
async fn a_secret_that_looks_encrypted_is_never_sent_as_what_it_is_the_ciphertext_of() -> TestResult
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
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Seen', $2)"#,
    )
    .bind(project_id)
    .bind(format!("seen-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let seen = encrypt("the password of another", secret);
    // As what they typed is stored.
    let stored = encrypt(&seen, secret);
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" (
               "_id", "version", "projectId", "name", "url", "authType", "bearerToken",
               "oauthClientSecret", "headers", "isEnabled"
           ) VALUES ($1, 1, $2, 'Mine', 'https://mcp.example.com/mcp', 'BearerToken', $3, $3, $4,
                     TRUE)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&stored)
    .bind(json!({ "X-Key": stored, "X-Plain": "ok" }))
    .execute(&pool)
    .await?;

    let props = InteractionProps::root();
    let to_test = store.server_to_test(id, &props).await?.ok_or("no server")?;
    assert_eq!(to_test.bearer_token, None);
    assert_eq!(to_test.oauth_client_secret, None);
    assert_eq!(
        to_test.headers,
        Some(json!({ "X-Key": "", "X-Plain": "ok" }))
    );
    let for_run = store.servers_for_run(project_id).await?;
    let (for_run, _) = for_run.first().ok_or("no server")?;
    assert_eq!(for_run.bearer_token.as_deref(), Some(seen.as_str()));
    assert_eq!(
        for_run.headers,
        Some(json!({ "X-Key": seen, "X-Plain": "ok" }))
    );

    // Headers that are encrypted whole hold their values as they were typed.
    let whole = json!({ "X-Key": seen, "X-Plain": "ok" }).to_string();
    sqlx::query(r#"UPDATE "ExternalMcpServer" SET "headers" = $2 WHERE "_id" = $1"#)
        .bind(id)
        .bind(json!(encrypt(&whole, secret)))
        .execute(&pool)
        .await?;
    let to_test = store.server_to_test(id, &props).await?.ok_or("no server")?;
    assert_eq!(
        to_test.headers,
        Some(json!({ "X-Key": "", "X-Plain": "ok" }))
    );
    let for_run = store.servers_for_run(project_id).await?;
    let (for_run, _) = for_run.first().ok_or("no server")?;
    assert_eq!(
        for_run.headers,
        Some(json!({ "X-Key": seen, "X-Plain": "ok" }))
    );
    Ok(())
}
