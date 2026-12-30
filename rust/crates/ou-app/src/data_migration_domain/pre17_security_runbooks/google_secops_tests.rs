//! Unit and live PostgreSQL tests covering transform edge cases, missing-table
//! skip, unique violations, and transient vs non-transient error paths in
//! `pre17_security_runbooks/google_secops.rs`.

use super::{
    move_google_secops_connections_to_security_event_connections,
    transform_legacy_google_secops_last_poll_result, transform_legacy_google_secops_run_result,
};
use ou_crypto::encrypt;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

async fn refuse_code(pool: &PgPool, table: &str, op: &str, errcode: &str) -> TestResult {
    let fn_name = format!(
        "ou_gs_refuse_{}_{}",
        table.to_ascii_lowercase(),
        op.to_ascii_lowercase()
    );
    let trig = format!("trg_{fn_name}");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE OR REPLACE FUNCTION \"{fn_name}\"() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN RAISE EXCEPTION 'refused {op} on {table}' USING ERRCODE = '{errcode}'; END; $$"
    )))
    .execute(pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP TRIGGER IF EXISTS \"{trig}\" ON \"{table}\""
    )))
    .execute(pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TRIGGER \"{trig}\" BEFORE {op} ON \"{table}\" \
         FOR EACH ROW EXECUTE FUNCTION \"{fn_name}\"()"
    )))
    .execute(pool)
    .await?;
    Ok(())
}

async fn allow(pool: &PgPool, table: &str, op: &str) -> TestResult {
    let trig = format!(
        "trg_ou_gs_refuse_{}_{}",
        table.to_ascii_lowercase(),
        op.to_ascii_lowercase()
    );
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP TRIGGER IF EXISTS \"{trig}\" ON \"{table}\""
    )))
    .execute(pool)
    .await?;
    Ok(())
}

#[test]
fn google_secops_transform_edge_cases() {
    // Non-object JSON passes through unchanged
    assert_eq!(
        transform_legacy_google_secops_run_result(Some(json!("raw-str"))),
        Some(json!("raw-str"))
    );
    assert_eq!(transform_legacy_google_secops_run_result(None), None);

    // Already-transformed SecurityConnectorTestReport passes through unchanged
    let already = json!({
        "provider": "google-secops",
        "summary": "All good",
        "checks": [{ "key": "auth", "status": "pass" }]
    });
    assert_eq!(
        transform_legacy_google_secops_run_result(Some(already.clone())),
        Some(already)
    );

    // Non-object check/sample, explicit key, empty name fallback check-N, warn/failed/unknown statuses,
    // existing providerDetails, forcedAdvance + windowEnd overlapFloor.
    let legacy = json!({
        "type": "poll",
        "forcedAdvance": true,
        "windowEnd": "2026-02-01T12:00:00Z",
        "providerDetails": { "existing": 1 },
        "basis": "eventTime",
        "checks": [
            "non-object-check",
            { "key": "explicit-key", "name": "Ignored", "status": "failed", "durationMs": 5 },
            { "name": "!!!", "status": "warn" },
            { "name": "Other", "status": "other-status" }
        ],
        "samples": [
            "non-object-sample",
            { "title": "Named", "severity": "High", "createdTime": "2026-02-01T11:00:00Z", "eventTime": "2026-02-01T11:01:00Z", "isAlert": true }
        ]
    });
    let out =
        transform_legacy_google_secops_last_poll_result(Some(legacy), Some("2026-02-01T12:00:00Z"));
    assert!(out.is_some());
    if let Some(val) = out {
        assert_eq!(val["overlapFloor"], json!("2026-02-01T12:00:00.000Z"));
        assert_eq!(val["providerDetails"]["existing"], json!(1));
        assert_eq!(val["providerDetails"]["basis"], json!("eventTime"));
        assert_eq!(val["checks"][0], json!("non-object-check"));
        assert_eq!(val["checks"][1]["key"], json!("explicit-key"));
        assert_eq!(val["checks"][1]["status"], json!("fail"));
        assert_eq!(val["checks"][2]["key"], json!("check-3"));
        assert_eq!(val["checks"][2]["status"], json!("warn"));
        assert_eq!(val["checks"][3]["status"], json!("skip"));
        assert_eq!(val["samples"][0], json!("non-object-sample"));
        assert_eq!(val["samples"][1]["isAlert"], json!(true));
    }
}

#[tokio::test]
async fn google_secops_migration_covers_missing_table_bad_secret_and_error_paths() -> TestResult {
    crate::test_logged();
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    // 1. Seed Project + 2 connections (one undecryptable, one valid) + run in the real baseline tables.
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'GsProj', 'gs-proj')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let bad_conn = Uuid::new_v4();
    let ok_conn = Uuid::new_v4();
    let enc_sa = encrypt(r#"{"type":"service_account"}"#, "sec");
    sqlx::query(
        r#"INSERT INTO "GoogleSecOpsConnection"
           ("_id", "version", "projectId", "name", "region", "instanceResourceName", "serviceAccountJson", "isEnabled")
           VALUES
             ($1, 1, $3, 'BadSecret', 'us', 'inst-1', 'enc:v1:not-valid-ciphertext', true),
             ($2, 1, $3, 'GoodConn', 'us', 'inst-2', $4, true)"#,
    )
    .bind(bad_conn)
    .bind(ok_conn)
    .bind(project_id)
    .bind(&enc_sa)
    .execute(&pool)
    .await?;

    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "GoogleSecOpsConnectionRun"
           ("_id", "version", "projectId", "googleSecOpsConnectionId", "type", "status")
           VALUES ($1, 1, $2, $3, 'poll', 'completed')"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(ok_conn)
    .execute(&pool)
    .await?;

    // 2. Non-transient INSERT error on SecurityEventConnection -> logs error & skips cleanly.
    refuse_code(&pool, "SecurityEventConnection", "INSERT", "P0001").await?;
    move_google_secops_connections_to_security_event_connections(&pool, "sec", None).await?;

    // 3. Transient INSERT error (40001) on SecurityEventConnection -> returns Err listing transient failure!
    refuse_code(&pool, "SecurityEventConnection", "INSERT", "40001").await?;
    let trans_ins =
        move_google_secops_connections_to_security_event_connections(&pool, "sec", None).await;
    assert!(trans_ins.is_err());

    // 4. Unique violation (23505) on SecurityEventConnection INSERT -> treated as AlreadyPresent!
    //    Combine with non-transient error on GoogleSecOpsConnection UPDATE & SecurityEventConnectionRun INSERT.
    refuse_code(&pool, "SecurityEventConnection", "INSERT", "23505").await?;
    refuse_code(&pool, "GoogleSecOpsConnection", "UPDATE", "P0001").await?;
    refuse_code(&pool, "SecurityEventConnectionRun", "INSERT", "P0001").await?;
    move_google_secops_connections_to_security_event_connections(&pool, "sec", None).await?;
    allow(&pool, "SecurityEventConnection", "INSERT").await?;
    allow(&pool, "GoogleSecOpsConnection", "UPDATE").await?;
    allow(&pool, "SecurityEventConnectionRun", "INSERT").await?;

    // 5. Now allow SecurityEventConnection INSERT, refuse GoogleSecOpsConnection UPDATE & run INSERT transiently (40001).
    refuse_code(&pool, "GoogleSecOpsConnection", "UPDATE", "40001").await?;
    refuse_code(&pool, "SecurityEventConnectionRun", "INSERT", "40001").await?;
    let trans_upd_run =
        move_google_secops_connections_to_security_event_connections(&pool, "sec", None).await;
    allow(&pool, "GoogleSecOpsConnection", "UPDATE").await?;
    allow(&pool, "SecurityEventConnectionRun", "INSERT").await?;
    assert!(trans_upd_run.is_err());

    // 6. Run cleanly end-to-end (copied row already exists, disables legacy row, copies run).
    move_google_secops_connections_to_security_event_connections(&pool, "sec", None).await?;
    let copied_type: String =
        sqlx::query_scalar(r#"SELECT "type" FROM "SecurityEventConnectionRun" WHERE "_id" = $1"#)
            .bind(run_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(copied_type, "poll");

    // 7. Drop legacy tables and verify missing-table early return Ok(()).
    sqlx::query(r#"DROP TABLE "GoogleSecOpsConnectionRun", "GoogleSecOpsConnection""#)
        .execute(&pool)
        .await?;
    move_google_secops_connections_to_security_event_connections(&pool, "sec", None).await?;

    Ok(())
}
