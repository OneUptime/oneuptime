//! Comprehensive PostgreSQL, ClickHouse, Valkey & HTTP tests for `pg_governance`:
//! `PgAuditLogRecorder` (`AuditEmitter` + `AuditLog:EndSessionsThatRanOut`),
//! `PostgresToolSet` (`pg_dump`/`pg_restore`), branding, help & support,
//! team compliance, session-length preview, audit log export, backups,
//! custom notification channels, and live AdminHealth cluster/query console.

#[path = "support/clickhouse.rs"]
mod clickhouse;
#[path = "support/identity.rs"]
mod identity;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, Request, StatusCode};
use axum::routing::{get, post};
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::{tenant, Header, Identities};
use ou_auth::session_length::{SessionLengthRule, SessionLengths};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::{EnvSource, PostgresSettings};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::session_audit::{SessionAuditAction, SessionAuditEvent, SessionOwner};
use ou_db_pg::{find_table, AuditEmitter, AuditEvent, SignInSettingsClearedAudit};
use ou_ee::backup_scheduler::BackupScheduler;
use ou_ee::governance::{
    build_pg_admin_health_router, build_pg_audit_export_router, build_pg_backup_router,
    build_pg_custom_channel_router, build_pg_help_and_support_router,
    build_pg_session_length_router, build_pg_team_compliance_router, build_pg_white_label_router,
    build_postgres_tool_env, candidate_postgres_bin_dirs, find_postgres_tool_sets,
    format_pg_active_query, format_pg_blocked_session, format_pg_vacuum_progress,
    get_postgres_major, map_pg_statements_result, parse_postgres_tool_version,
    pick_postgres_tool_set, resolve_backup_storage_dir, run_postgres_tool, summarize_tool_error,
    verify_safe_artifact_path, PgAuditLogRecorder, PgGovernanceApiState, PgGovernanceStore,
    ACTIVITY_QUERY_TEXT_LENGTH, AUDIT_LOG_CH_TABLE, BACKUP_POSTGRES_BIN_DIR_ENV,
    BACKUP_STORAGE_DIR_ENV,
};
use ou_ee::license::{
    compute_ed25519_jwk_thumbprint, issue_license_token, InMemoryLicenseInputsLoader,
    LicenseInputs, LicenseProvider, LicenseTokenClaims, TrustedLicenseKeyRing,
    LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER,
};
use ou_ee::pg_billing::BillingMailer;
use ou_ee::pg_governance::{
    build_redacted_audit_changes, resolve_audit_resource_metadata,
    resolve_safe_backup_artifact_path, AuditLogExportRunOptions,
};
use ou_http_kit::{
    encode_cluster_key_header_value, AllowlistEntry, SsrfPolicy, CLUSTER_KEY_HEADER,
};
use parking_lot::{Mutex, RwLock};
use serde_json::{json, Map, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PNG_1X1_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

fn make_license_provider(
    valid: bool,
    white_label: bool,
) -> Result<Arc<LicenseProvider>, Box<dyn std::error::Error>> {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
        .map_err(|_| "pkcs8 failed")?;
    let kp = Ed25519KeyPair::from_pkcs8_maybe_unchecked(pkcs8.as_ref()).map_err(|_| "kp failed")?;
    let mut spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    spki.extend_from_slice(kp.public_key().as_ref());
    let pub_pem = format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        BASE64_STD.encode(&spki)
    );
    let raw_pub: [u8; 32] = kp.public_key().as_ref().try_into()?;
    let kid = compute_ed25519_jwk_thumbprint(&raw_pub);
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(&kid, &pub_pem)?;

    let now = Utc::now();
    let inputs = if valid {
        let (_, tok) = issue_license_token(
            &kp,
            LicenseTokenClaims {
                iss: LICENSE_TOKEN_ISSUER.to_string(),
                aud: LICENSE_TOKEN_AUDIENCE.to_string(),
                sub: "gov-lic".to_string(),
                license_key: "gov-key".to_string(),
                company_name: "GovCo".to_string(),
                user_limit: None,
                is_evaluation: false,
                features: vec!["*".to_string()],
                exp: (now + ChronoDuration::days(30)).timestamp(),
                iat: Some(now.timestamp()),
                instance_id: None,
                environment: None,
                can_be_white_labelled: Some(white_label),
            },
        )?;
        LicenseInputs {
            db_token: Some(tok),
            ..LicenseInputs::default()
        }
    } else {
        LicenseInputs {
            enterprise_edition_first_seen_at: Some(now - ChronoDuration::days(60)),
            ..LicenseInputs::default()
        }
    };
    Ok(Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(inputs)),
        ring,
    )))
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[Header],
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = match body {
        Some(v) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&v)?))?,
        None => builder.body(Body::empty())?,
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, val))
}

/// Runs what `Backup:RunBackups` runs until nothing more starts: each tick, and the run it
/// started, which goes on after the tick returned, to its end. How many things the ticks did.
async fn run_backups(
    store: &Arc<PgGovernanceStore>,
    env: &EnvSource,
    now: chrono::DateTime<Utc>,
) -> Result<u64, Box<dyn std::error::Error>> {
    let scheduler = BackupScheduler::new(Arc::clone(store), Arc::new(Semaphore::in_process()));
    let mut done = 0u64;
    loop {
        let tick = scheduler.tick(env, true, now).await?;
        done += tick.count();
        if tick.started.is_none() {
            return Ok(done);
        }
        scheduler.wait_for_current_run().await;
    }
}

async fn closed_pool() -> PgPool {
    let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
    pool.close().await;
    pool
}

/// A run of the audit log exports, as the job runs them on a licensed installation.
fn audit_export_options(semaphore: &Semaphore) -> AuditLogExportRunOptions<'_> {
    AuditLogExportRunOptions {
        is_exporting_active: true,
        is_billing_enabled: false,
        semaphore,
        run_budget: std::time::Duration::from_secs(120),
        retry_delay: std::time::Duration::from_millis(50),
        lock_timeout: std::time::Duration::from_secs(60),
        dashboard_url: "https://oneuptime.test",
        host: "",
    }
}

#[tokio::test]
async fn pg_audit_log_recorder_clickhouse_and_session_timeout_job() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
           (_id, version, name, slug, "planName", "enableAuditLogs",
            "auditLogsRetentionInDays", "storeSystemEventsInAuditLogs")
           VALUES ($1, 1, 'AuditProj', 'audit-proj', 'Enterprise', true, 30, true)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug)
           VALUES ($1, 1, 'Alice', 'alice@audit.test', 'alice-audit')"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let valid_lic = make_license_provider(true, true)?;
    let recorder = PgAuditLogRecorder::new(pool.clone(), ch.clone(), valid_lic.clone(), false);
    assert!(format!("{recorder:?}").contains("PgAuditLogRecorder"));

    // Emit via AuditEmitter trait!
    recorder
        .emit_audit(AuditEvent {
            table_name: "Monitor".to_string(),
            operation: "create".to_string(),
            record_id: Uuid::new_v4().to_string(),
            tenant_id: Some(project_id.to_string()),
            user_id: Some(user_id.to_string()),
            actor_type: "User".to_string(),
            actor_id: Some(user_id.to_string()),
            api_key_name: None,
            mcp_client_name: None,
            workflow_name: None,
        })
        .await;

    // Second emit hits project_cache, then TTL expiry refreshes it, plus delete/download ops,
    // unknown project, disabled project, and unknown user_id.
    recorder.set_billing_enabled(true);
    let now = Utc::now();
    let recorded = recorder
        .record_event(
            &AuditEvent {
                table_name: "Monitor".to_string(),
                operation: "update".to_string(),
                record_id: Uuid::new_v4().to_string(),
                tenant_id: Some(project_id.to_string()),
                user_id: Some(Uuid::new_v4().to_string()),
                actor_type: "System".to_string(),
                actor_id: None,
                api_key_name: None,
                mcp_client_name: None,
                workflow_name: None,
            },
            now,
        )
        .await?;
    assert!(recorded);
    // Past cache TTL refreshes from PG (also covers delete & download actions).
    for op in ["delete", "download"] {
        assert!(
            recorder
                .record_event(
                    &AuditEvent {
                        table_name: "Monitor".to_string(),
                        operation: op.to_string(),
                        record_id: Uuid::new_v4().to_string(),
                        tenant_id: Some(project_id.to_string()),
                        user_id: None,
                        actor_type: "User".to_string(),
                        actor_id: None,
                        api_key_name: None,
                        mcp_client_name: None,
                        workflow_name: None,
                    },
                    now + ChronoDuration::seconds(600),
                )
                .await?
        );
    }
    recorder.invalidate_project_settings(project_id);

    // Unknown project returns false; disabled project returns false.
    let disabled_project_id = Uuid::new_v4();
    let deleted_project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
           (_id, version, name, slug, "planName", "enableAuditLogs", "deletedAt")
           VALUES ($1, 1, 'NoAudit', 'no-audit', 'Enterprise', false, NULL),
                  ($2, 1, 'DelAudit', 'del-audit', 'Enterprise', true, NOW())"#,
    )
    .bind(disabled_project_id)
    .bind(deleted_project_id)
    .execute(&pool)
    .await?;
    for (tid, label) in [
        (Uuid::new_v4(), "unknown"),
        (disabled_project_id, "disabled"),
    ] {
        assert!(
            !recorder
                .record_event(
                    &AuditEvent {
                        table_name: label.to_string(),
                        operation: "create".to_string(),
                        record_id: Uuid::new_v4().to_string(),
                        tenant_id: Some(tid.to_string()),
                        user_id: None,
                        actor_type: "User".to_string(),
                        actor_id: None,
                        api_key_name: None,
                        mcp_client_name: None,
                        workflow_name: None,
                    },
                    now,
                )
                .await?
        );
    }

    // Event without tenant_id is skipped cleanly.
    assert!(
        !recorder
            .record_event(
                &AuditEvent {
                    table_name: "GlobalConfig".to_string(),
                    operation: "update".to_string(),
                    record_id: Uuid::nil().to_string(),
                    tenant_id: None,
                    user_id: None,
                    actor_type: "System".to_string(),
                    actor_id: None,
                    api_key_name: None,
                    mcp_client_name: None,
                    workflow_name: None,
                },
                now,
            )
            .await?
    );

    // Verify ClickHouse AuditLogV2 received rows!
    let ch_rows: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT resourceType, action, userEmail FROM {AUDIT_LOG_CH_TABLE} WHERE projectId = '{project_id}'"
        ))
        .await?;
    assert_eq!(ch_rows.len(), 4);

    // Link user to both the disabled project and soft-deleted project to cover ineligible & missing project skips.
    for extra_pid in [disabled_project_id, deleted_project_id] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" (_id, version, "projectId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(extra_pid)
        .bind(user_id)
        .execute(&pool)
        .await?;
    }

    // Test AuditLog:EndSessionsThatRanOut:
    // - refresh-expired within 24h -> revoked
    // - max-length-expired within 24h -> revoked
    // - idle-expired WITH reportsActivityWhileInUse=true (> idle + 30m) -> revoked
    // - idle within 30m sweep margin (15m idle, 25m ago) -> KEPT (#14489 #10)
    // - idle-expired WITHOUT reportsActivityWhileInUse (mobile app!) -> KEPT
    // - refresh-expired > 24h ago (pre-upgrade old session!) -> KEPT
    // - active session -> KEPT
    let s_refresh = Uuid::new_v4();
    let s_length = Uuid::new_v4();
    let s_idle = Uuid::new_v4();
    let s_within_margin = Uuid::new_v4();
    let s_mobile_idle = Uuid::new_v4();
    let s_old_expired = Uuid::new_v4();
    let s_active = Uuid::new_v4();
    for (sid, created, refresh_exp, last_active, info) in [
        (
            s_refresh,
            now - ChronoDuration::minutes(5),
            now - ChronoDuration::minutes(1),
            Some(now),
            None,
        ),
        (
            s_length,
            now - ChronoDuration::minutes(120),
            now + ChronoDuration::hours(2),
            Some(now),
            None,
        ),
        (
            s_idle,
            now - ChronoDuration::minutes(55),
            now + ChronoDuration::hours(2),
            Some(now - ChronoDuration::minutes(50)),
            Some(json!({"reportsActivityWhileInUse": true})),
        ),
        (
            s_within_margin,
            now - ChronoDuration::minutes(30),
            now + ChronoDuration::hours(2),
            Some(now - ChronoDuration::minutes(25)),
            Some(json!({"reportsActivityWhileInUse": true})),
        ),
        (
            s_mobile_idle,
            now - ChronoDuration::minutes(55),
            now + ChronoDuration::hours(2),
            Some(now - ChronoDuration::minutes(50)),
            None,
        ),
        (
            s_old_expired,
            now - ChronoDuration::days(5),
            now - ChronoDuration::days(3),
            Some(now - ChronoDuration::days(4)),
            None,
        ),
        (
            s_active,
            now - ChronoDuration::minutes(5),
            now + ChronoDuration::hours(2),
            Some(now - ChronoDuration::minutes(1)),
            Some(json!({"reportsActivityWhileInUse": true})),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "UserSession"
               (_id, version, "createdAt", "userId", "refreshToken", "refreshTokenExpiresAt", "lastActiveAt", "deviceName", "additionalInfo")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Chrome', $7)"#,
        )
        .bind(sid)
        .bind(created)
        .bind(user_id)
        .bind(format!("rt-{sid}"))
        .bind(refresh_exp)
        .bind(last_active)
        .bind(info)
        .execute(&pool)
        .await?;
    }

    let lengths = Some(SessionLengths {
        standard: SessionLengthRule {
            length_in_minutes: Some(60),
            idle_timeout_in_minutes: Some(15),
        },
        sso: SessionLengthRule {
            length_in_minutes: None,
            idle_timeout_in_minutes: None,
        },
    });
    let ended = recorder.end_sessions_that_ran_out(lengths, now).await?;
    assert_eq!(ended, 3);
    // Repeat immediately -> 0 sessions remain expired.
    assert_eq!(recorder.end_sessions_that_ran_out(lengths, now).await?, 0);

    // Expired session for a user belonging to NO projects -> ended = 1, ndjson_lines empty (covers L382).
    let solo_user = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug)
           VALUES ($1, 1, 'Solo', 'solo@audit.test', 'solo-audit')"#,
    )
    .bind(solo_user)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserSession"
           (_id, version, "createdAt", "userId", "refreshToken", "refreshTokenExpiresAt")
           VALUES ($1, 1, $2, $3, 'rt-solo', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(now - ChronoDuration::minutes(10))
    .bind(solo_user)
    .bind(now - ChronoDuration::minutes(1))
    .execute(&pool)
    .await?;
    assert_eq!(recorder.end_sessions_that_ran_out(lengths, now).await?, 1);

    // Closed pool exercises gov_err_str and AuditEmitter warn logging.
    let closed_rec =
        PgAuditLogRecorder::new(closed_pool().await, ch.clone(), valid_lic.clone(), false);
    let err_ev = AuditEvent {
        table_name: "Monitor".to_string(),
        operation: "create".to_string(),
        record_id: Uuid::new_v4().to_string(),
        tenant_id: Some(project_id.to_string()),
        user_id: None,
        actor_type: "User".to_string(),
        actor_id: None,
        api_key_name: None,
        mcp_client_name: None,
        workflow_name: None,
    };
    assert!(closed_rec.record_event(&err_ev, now).await.is_err());
    closed_rec.emit_audit(err_ev).await;

    // Unlicensed self-hosted recorder skips recording and session ending.
    let unlic_rec = PgAuditLogRecorder::new(
        pool.clone(),
        ch.clone(),
        make_license_provider(false, false)?,
        false,
    );
    assert_eq!(unlic_rec.end_sessions_that_ran_out(lengths, now).await?, 0);
    Ok(())
}

#[tokio::test]
async fn postgres_backup_tools_discovery_selection_and_execution() -> TestResult {
    assert_eq!(
        parse_postgres_tool_version("pg_dump (PostgreSQL) 16.4 (Debian 16.4-1)"),
        Some((16, "16.4".to_string()))
    );
    assert_eq!(parse_postgres_tool_version("not postgres"), None);
    assert_eq!(get_postgres_major(160_004), 16);

    let dir = tempfile::TempDir::new()?;
    let dump_path = dir.path().join("pg_dump");
    let restore_path = dir.path().join("pg_restore");
    let script = "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"pg_dump (PostgreSQL) 16.4\"; exit 0; fi\nif [ \"$1\" = \"--fail\" ]; then echo \"pg_dump: error: simulated boom\" >&2; exit 2; fi\necho \"DUMP_OK\"\n";
    std::fs::write(&dump_path, script)?;
    std::fs::write(&restore_path, script)?;
    std::fs::set_permissions(&dump_path, std::fs::Permissions::from_mode(0o755))?;
    std::fs::set_permissions(&restore_path, std::fs::Permissions::from_mode(0o755))?;

    // Also test PATH scanning (duplicate entries, empty entry, unparseable binary, non-executable binary)
    // and nonexistent tool execution error.
    let bad_dir = tempfile::TempDir::new()?;
    let bad_ver = bad_dir.path().join("pg_dump");
    let bad_rest = bad_dir.path().join("pg_restore");
    std::fs::write(&bad_ver, "#!/bin/sh\necho \"not a version\"\n")?;
    std::fs::write(&bad_rest, "#!/bin/sh\necho ok\n")?;
    std::fs::set_permissions(&bad_ver, std::fs::Permissions::from_mode(0o755))?;
    std::fs::set_permissions(&bad_rest, std::fs::Permissions::from_mode(0o755))?;

    let unexec_dir = tempfile::TempDir::new()?;
    let unexec_dump = unexec_dir.path().join("pg_dump");
    let unexec_rest = unexec_dir.path().join("pg_restore");
    std::fs::write(&unexec_dump, "#!/nonexistent/interp\n")?;
    std::fs::write(&unexec_rest, "#!/bin/sh\n")?;
    std::fs::set_permissions(&unexec_dump, std::fs::Permissions::from_mode(0o755))?;
    std::fs::set_permissions(&unexec_rest, std::fs::Permissions::from_mode(0o755))?;

    let path_str = format!(
        "{}:::{}:{}:{}",
        dir.path().display(),
        dir.path().display(),
        bad_dir.path().display(),
        unexec_dir.path().display(),
    );
    // 0. Empty env (neither BACKUP_POSTGRES_BIN_DIR nor PATH) scans default system dirs only.
    let empty_env = EnvSource::from_pairs(std::iter::empty::<(&str, &str)>());
    assert!(!candidate_postgres_bin_dirs(&empty_env).is_empty());

    // 1. Default + PATH scan (without BACKUP_POSTGRES_BIN_DIR) covers system dirs, PATH dedup,
    //    empty entries, unparseable binary, and non-executable binary.
    let path_env = EnvSource::from_pairs([("PATH", path_str.as_str())]);
    assert!(!candidate_postgres_bin_dirs(&path_env).is_empty());
    let path_sets = find_postgres_tool_sets(&path_env);
    assert!(path_sets.iter().any(|s| s.major == 16));

    // 2. Explicit BACKUP_POSTGRES_BIN_DIR honors the operator's override exclusively, so
    //    host-installed PostgreSQL binaries never shadow or break version selection.
    let custom_env = EnvSource::from_pairs([
        (
            BACKUP_POSTGRES_BIN_DIR_ENV,
            dir.path().to_str().ok_or("non-utf8 temp dir")?,
        ),
        ("PATH", path_str.as_str()),
    ]);
    assert_eq!(
        candidate_postgres_bin_dirs(&custom_env),
        vec![dir.path().to_path_buf()]
    );
    let sets = find_postgres_tool_sets(&custom_env);
    assert_eq!(sets.len(), 1);
    let picked = pick_postgres_tool_set(&sets, 16, 15)?;
    assert_eq!(picked.major, 16);
    assert!(pick_postgres_tool_set(&sets, 17, 15).is_err());
    assert!(pick_postgres_tool_set(&[], 16, 15).is_err());

    let pg_settings = PostgresSettings {
        host: "127.0.0.1".to_string(),
        port: 5432,
        username: "postgres".to_string(),
        password: "pw".to_string(),
        database: "oneuptime".to_string(),
        connect_timeout_ms: 5000,
        tls: None,
    };
    let tool_env = build_postgres_tool_env(&pg_settings);
    assert!(tool_env.iter().any(|(k, _)| *k == "PGHOST"));

    let out = run_postgres_tool(&picked.pg_dump, &[], &tool_env).await?;
    assert!(String::from_utf8_lossy(&out).contains("DUMP_OK"));
    assert!(
        run_postgres_tool(Path::new("/nonexistent/pg_dump_xyz"), &[], &tool_env)
            .await
            .is_err()
    );
    let err = run_postgres_tool(&picked.pg_dump, &["--fail"], &tool_env)
        .await
        .err()
        .ok_or("expected failure")?;
    assert!(err.contains("simulated boom"));
    assert_eq!(summarize_tool_error(""), "");
    assert_eq!(summarize_tool_error("line 1\nline 2"), "line 2");
    Ok(())
}

#[tokio::test]
async fn pg_governance_store_and_all_8_routers() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let store = Arc::new(PgGovernanceStore::new(
        pool.clone(),
        ch.clone(),
        Some(cache),
    ));
    assert!(format!("{store:?}").contains("PgGovernanceStore"));

    let ids = Identities::new();
    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let team_no_rules = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let compliant_user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug)
           VALUES ($1, 1, 'GovP1', 'gov-p1'), ($2, 1, 'GovP2', 'gov-p2')"#,
    )
    .bind(project_id)
    .bind(other_project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug)
           VALUES ($1, 1, 'Bob', 'bob@gov.test', 'bob-gov'),
                  ($2, 1, 'Carol', 'carol@gov.test', 'carol-gov')"#,
    )
    .bind(user_id)
    .bind(compliant_user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Oncall', 'oncall'),
                  ($3, 1, $2, 'NoRules', 'no-rules')"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(team_no_rules)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "teamId", "projectId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true),
                  ($5, 1, $2, $3, $6, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(team_id)
    .bind(project_id)
    .bind(user_id)
    .bind(Uuid::new_v4())
    .bind(compliant_user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" (_id, version, "projectId", "userId", email, "isVerified", "verificationCode")
           VALUES ($1, 1, $2, $3, 'carol@gov.test', true, '123456')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(compliant_user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamComplianceSetting" (_id, version, "projectId", "teamId", enabled, "ruleType")
           VALUES ($1, 1, $2, $3, true, 'HasNotificationEmailMethod')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .execute(&pool)
    .await?;

    let p1 = ids.known_project(&project_id.to_string());
    let p2 = ids.known_project(&other_project_id.to_string());
    let p_bad = ids.known_project("not-a-uuid");
    let admin = ids.master_admin()?;
    let user = ids.user()?;
    let member1 = ids.member(p1, &["ProjectOwner", "ReadTeam", "ManageAuditLogExports"])?;
    let member2 = ids.member(p2, &["ProjectOwner", "ReadTeam"])?;
    let member_bad = ids.member(
        p_bad,
        &["ProjectOwner", "ReadTeam", "ManageAuditLogExports"],
    )?;
    let api_key = ids.project_api_key(p1, &["ProjectOwner"])?;

    let license = make_license_provider(true, true)?;
    let cluster_secret = "gov-cluster-secret-key";
    let state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license: license.clone(),
        internal_service_secret: cluster_secret.to_string(),
        store: store.clone(),
    });
    assert!(!format!("{state:?}").contains(cluster_secret));

    // ---- 1. WhiteLabel Router ----
    let wl = build_pg_white_label_router(state.clone(), ids.auth());
    let data_url = format!("data:image/png;base64,{PNG_1X1_B64}");
    assert_eq!(
        send(&wl, "GET", "/branding/logo", &[], None).await?.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&wl, "PUT", "/branding/settings", &[user], Some(json!({})))
            .await?
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Invalid JSON body -> 400.
    let bad_json_req = Request::builder()
        .method("PUT")
        .uri("/branding/settings")
        .header(admin.0, admin.1)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(b"not-json".to_vec()))?;
    assert_eq!(
        wl.clone().oneshot(bad_json_req).await?.status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &wl,
            "PUT",
            "/branding/settings",
            &[admin],
            Some(json!({"logo":"not-valid"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Partial settings (only productName) -> 200, keeps images null.
    assert_eq!(
        send(
            &wl,
            "PUT",
            "/branding/settings",
            &[admin],
            Some(json!({"productName":"PartialOps"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    let (st, put_body) = send(
        &wl,
        "PUT",
        "/branding/settings",
        &[admin],
        Some(json!({
            "productName": "AcmeOps",
            "websiteUrl": "https://acmeops.example.com",
            "logo": data_url,
            "darkLogo": data_url,
            "favicon": data_url
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(put_body["logo"]["type"], "image/png");
    let (st, s) = send(&wl, "GET", "/branding/settings", &[admin], None).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(s["productName"], "AcmeOps");
    assert_eq!(s["websiteUrl"], "https://acmeops.example.com");
    assert_eq!(s["logo"]["type"], "image/png");
    assert!(s["logo"]["url"]
        .as_str()
        .is_some_and(|u| u.starts_with("/api/branding/logo?v=")));
    assert_eq!(s["darkLogo"]["type"], "image/png");
    assert_eq!(s["favicon"]["type"], "image/png");
    // Partial update of productName alone MUST NOT erase stored images or websiteUrl!
    let (st, partial) = send(
        &wl,
        "PUT",
        "/branding/settings",
        &[admin],
        Some(json!({"productName": "AcmeOps2"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(partial["productName"], "AcmeOps2");
    assert_eq!(partial["websiteUrl"], "https://acmeops.example.com");
    assert_eq!(partial["logo"]["type"], "image/png");
    assert_eq!(partial["darkLogo"]["type"], "image/png");
    assert_eq!(partial["favicon"]["type"], "image/png");
    assert_eq!(
        send(&wl, "GET", "/branding/logo", &[], None).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&wl, "GET", "/branding/dark-logo", &[], None).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&wl, "GET", "/branding/favicon", &[], None).await?.0,
        StatusCode::OK
    );

    // Corrupt stored brandingLogo -> GET /branding/logo stealth-404s.
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "brandingLogo" = 'corrupt-not-data-url'
           WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        send(&wl, "GET", "/branding/logo", &[], None).await?.0,
        StatusCode::NOT_FOUND
    );

    // Stealth 404 when white-label is not entitled!
    let unentitled_wl = build_pg_white_label_router(
        Arc::new(PgGovernanceApiState {
            is_billing_enabled: false,
            license: make_license_provider(true, false)?,
            internal_service_secret: String::new(),
            store: store.clone(),
        }),
        ids.auth(),
    );
    assert_eq!(
        send(&unentitled_wl, "GET", "/branding/settings", &[admin], None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &unentitled_wl,
            "PUT",
            "/branding/settings",
            &[admin],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&unentitled_wl, "GET", "/branding/logo", &[], None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );

    // ---- 2. AuditLogExport Router + Real Destination Delivery & Failure Honesty ----
    let audit_hook_router = Router::new()
        .route("/audit-ok", post(|| async { StatusCode::OK }))
        .route("/audit-fail", post(|| async { StatusCode::BAD_GATEWAY }));
    let audit_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let audit_addr = audit_listener.local_addr()?;
    let audit_srv = tokio::spawn(async move {
        let _ = axum::serve(audit_listener, audit_hook_router).await;
    });
    store.set_webhook_ssrf_policy(SsrfPolicy {
        allowlist: [AllowlistEntry::parse(&audit_addr.ip().to_string())]
            .into_iter()
            .flatten()
            .collect(),
        ..SsrfPolicy::default()
    });
    let audit_ok_url = format!("http://{audit_addr}/audit-ok");
    let audit_fail_url = format!("http://{audit_addr}/audit-fail");

    // Insert a settled ClickHouse AuditLogV2 row so run_pending_audit_exports delivers real rows,
    // plus a failing export whose cursor MUST NOT advance (#14481 Finding 1).
    let settled_time = Utc::now() - ChronoDuration::minutes(10);
    let ch_line = format!(
        "{}\n",
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "resourceType": "Monitor",
            "action": "Create",
            "userType": "User",
            "changes": "[]",
            "createdAt": settled_time.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
            "retentionDate": (Utc::now() + ChronoDuration::days(30)).format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
        })
    );
    ch.insert_json_each_row_bytes(AUDIT_LOG_CH_TABLE, ch_line.as_bytes())
        .await?;
    let export_ok_id = Uuid::new_v4();
    let export_inst_id = Uuid::new_v4();
    let export_fail_id = Uuid::new_v4();
    // Each exports from two hours ago (its Export From); without one, from when it was made.
    sqlx::query(
        r#"INSERT INTO "AuditLogExport" (_id, version, "projectId", name, "destinationType", config, "isEnabled", "startsAt")
           VALUES ($1, 1, $2, 'SIEM Export', 'webhook', $3, true, $5),
                  ($4, 1, NULL, 'Instance Export', 'webhook', $3, true, $5),
                  ($6, 1, $2, 'Failing Export', 'webhook', $7, true, $5)"#,
    )
    .bind(export_ok_id)
    .bind(project_id)
    .bind(json!({"url": audit_ok_url}))
    .bind(export_inst_id)
    .bind(Utc::now() - ChronoDuration::hours(2))
    .bind(export_fail_id)
    .bind(json!({"url": audit_fail_url}))
    .execute(&pool)
    .await?;
    let semaphore = Semaphore::in_process();
    let run = store
        .run_pending_audit_exports(audit_export_options(&semaphore), Utc::now())
        .await?;
    assert_eq!(
        (run.exports, run.batches, run.destination_failures),
        (3, 2, 1)
    );
    assert!(run.delivered >= 2);
    let (fail_cursor, fail_cnt, fail_err): (Option<chrono::DateTime<Utc>>, i32, Option<String>) =
        sqlx::query_as(
            r#"SELECT "cursorCreatedAt", "consecutiveFailureCount", "lastError"
               FROM "AuditLogExport" WHERE _id = $1"#,
        )
        .bind(export_fail_id)
        .fetch_one(&pool)
        .await?;
    assert!(fail_cursor.is_none());
    assert_eq!(fail_cnt, 1);
    assert!(fail_err.is_some());

    // Unreachable ClickHouse returns None from oldest_audit_retention_date.
    let bad_ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let bad_ch_store = PgGovernanceStore::new(pool.clone(), bad_ch, None);
    assert!(bad_ch_store
        .oldest_audit_retention_date(None)
        .await
        .is_none());

    let ae = build_pg_audit_export_router(state.clone(), ids.auth());
    // Empty body fails honestly (400) instead of faking {"ok": true}!
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/test",
            &[member1, tenant(p1)],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/test",
            &[member1, tenant(p1)],
            Some(json!({"destinationType": "webhook", "config": {"url": audit_ok_url}}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/entries-lost-at",
            &[member1, tenant(p1)],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/entries-lost-at",
            &[member_bad, tenant(p_bad)],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/instance/test",
            &[admin],
            Some(json!({"exportId": export_inst_id.to_string()}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/instance/entries-lost-at",
            &[admin],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/instance/test",
            &[user],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    store.set_webhook_ssrf_policy(SsrfPolicy::default());
    audit_srv.abort();

    // ---- 3. TeamCompliance Router (cross-tenant isolation!) ----
    let tc = build_pg_team_compliance_router(state.clone(), ids.auth());
    let (st, comp) = send(
        &tc,
        "GET",
        &format!("/team/compliance-status/{team_id}"),
        &[member1, tenant(p1)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(comp["teamId"], team_id.to_string());
    assert_eq!(comp["complianceSettings"].as_array().map(Vec::len), Some(1));
    assert_eq!(comp["complianceSettings"][0]["compliantCount"], 1);
    assert_eq!(comp["complianceSettings"][0]["nonCompliantCount"], 1);
    let statuses = comp["userComplianceStatuses"]
        .as_array()
        .ok_or("expected userComplianceStatuses array")?;
    assert_eq!(statuses.len(), 2);
    assert_eq!(
        statuses
            .iter()
            .find(|u| u["userId"] == user_id.to_string())
            .and_then(|u| u["isCompliant"].as_bool()),
        Some(false)
    );
    assert_eq!(
        statuses
            .iter()
            .find(|u| u["userId"] == compliant_user_id.to_string())
            .and_then(|u| u["isCompliant"].as_bool()),
        Some(true)
    );
    assert_eq!(comp["invitedMemberCount"], 0);
    let (st, comp_nr) = send(
        &tc,
        "GET",
        &format!("/team/compliance-status/{team_no_rules}"),
        &[member1, tenant(p1)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        comp_nr["complianceSettings"].as_array().map(Vec::len),
        Some(0)
    );
    assert_eq!(
        comp_nr["userComplianceStatuses"].as_array().map(Vec::len),
        Some(0)
    );
    // Cross-tenant access refused with 422, bad caller project UUID with 422, invalid team UUID with 400!
    assert_eq!(
        send(
            &tc,
            "GET",
            &format!("/team/compliance-status/{team_id}"),
            &[member2, tenant(p2)],
            None
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(
            &tc,
            "GET",
            &format!("/team/compliance-status/{team_id}"),
            &[member_bad, tenant(p_bad)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &tc,
            "GET",
            "/team/compliance-status/not-uuid",
            &[member1, tenant(p1)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // ---- 4. SessionLength Preview Router ----
    // Insert an old UserSession for user_id so preview_session_length hits includes_you = true!
    sqlx::query(
        r#"INSERT INTO "UserSession"
           (_id, version, "createdAt", "userId", "refreshToken", "refreshTokenExpiresAt")
           VALUES ($1, 1, $2, $3, 'rt-prev-1', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now() - ChronoDuration::hours(3))
    .bind(user_id)
    .bind(Utc::now() + ChronoDuration::hours(3))
    .execute(&pool)
    .await?;
    let (signed_out, includes_you) = store
        .preview_session_length(60, &user_id.to_string(), Utc::now())
        .await?;
    assert_eq!(signed_out, 1);
    assert!(includes_you);

    let sl = build_pg_session_length_router(state.clone(), ids.auth());
    assert_eq!(
        send(
            &sl,
            "POST",
            "/session-length/preview",
            &[user],
            Some(json!({"sessionLengthInMinutes": 60}))
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (st, prev) = send(
        &sl,
        "POST",
        "/session-length/preview",
        &[admin],
        Some(json!({"sessionLengthInMinutes": 60})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(prev["peopleSignedOut"].is_number());

    // ---- 5. HelpAndSupport Router ----
    let hs = build_pg_help_and_support_router(state.clone(), ids.auth());
    // Before setting helpAndSupport, both endpoints return `{}` when NULL in DB.
    assert_eq!(
        send(
            &hs,
            "GET",
            "/global-config/help-and-support/links",
            &[user],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &hs,
            "GET",
            "/global-config/help-and-support",
            &[admin],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &hs,
            "GET",
            "/global-config/help-and-support/links",
            &[api_key],
            None
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(
            &hs,
            "POST",
            "/global-config/help-and-support",
            &[admin],
            Some(json!({
                "item": "helpLink",
                "choice": "link",
                "value": "https://support.acme.test"
            }))
        )
        .await?
        .0,
        StatusCode::OK
    );
    let (st, got) = send(
        &hs,
        "GET",
        "/global-config/help-and-support",
        &[admin],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got["settings"]["helpLink"]["choice"], "link");
    assert_eq!(
        got["settings"]["helpLink"]["value"],
        "https://support.acme.test"
    );
    assert_eq!(got["isOneUptimeCloud"], false);
    assert!(got["canSendEmail"].is_boolean());
    let (st, links) = send(
        &hs,
        "GET",
        "/global-config/help-and-support/links",
        &[user],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(links["helpLink"]["choice"], "link");
    assert_eq!(links["helpLink"]["value"], "https://support.acme.test");

    // ---- 6. Backup Router + Real pg_dump/pg_restore Execution & Path Safety ----
    let bk_storage = tempfile::TempDir::new()?;
    let bk_storage_str = bk_storage.path().to_str().ok_or("bad storage tmp dir")?;
    let empty_bin_dir = tempfile::TempDir::new()?;
    let empty_bin_str = empty_bin_dir.path().to_str().ok_or("bad empty bin dir")?;
    let bk_env_no_tools = EnvSource::from_pairs([
        (BACKUP_STORAGE_DIR_ENV, bk_storage_str),
        (BACKUP_POSTGRES_BIN_DIR_ENV, empty_bin_str),
    ]);
    store.set_backup_env(bk_env_no_tools.clone());

    // Safe path helpers reject traversal, NUL bytes, escaping absolute paths, symlinks escaping
    // the backup root, and directories, and default to temp_dir when env is unset.
    let default_dir = resolve_backup_storage_dir(None, &EnvSource::new())?;
    assert!(default_dir.is_dir());
    assert!(resolve_backup_storage_dir(Some("../escape"), &bk_env_no_tools).is_err());
    assert!(resolve_backup_storage_dir(Some("bad\0path"), &bk_env_no_tools).is_err());
    assert!(resolve_backup_storage_dir(Some("/etc"), &bk_env_no_tools).is_err());
    let outside_dir = tempfile::TempDir::new()?;
    let symlink_escape = bk_storage.path().join("escape_link");
    std::os::unix::fs::symlink(outside_dir.path(), &symlink_escape)?;
    assert!(resolve_backup_storage_dir(Some("escape_link"), &bk_env_no_tools).is_err());
    assert!(resolve_backup_storage_dir(Some("escape_link/nested"), &bk_env_no_tools).is_err());
    assert!(!outside_dir.path().join("nested").exists());
    assert!(resolve_backup_storage_dir(
        Some(symlink_escape.to_str().ok_or("bad symlink path")?),
        &bk_env_no_tools,
    )
    .is_err());
    let sub_dir = resolve_backup_storage_dir(Some("nightly"), &bk_env_no_tools)?;
    assert!(sub_dir.starts_with(std::fs::canonicalize(bk_storage.path())?));
    let abs_inside = bk_storage.path().join("daily");
    let abs_resolved = resolve_backup_storage_dir(
        Some(abs_inside.to_str().ok_or("bad path")?),
        &bk_env_no_tools,
    )?;
    assert!(abs_resolved.starts_with(std::fs::canonicalize(bk_storage.path())?));
    assert!(verify_safe_artifact_path("", bk_storage.path()).is_err());
    assert!(verify_safe_artifact_path("../outside", bk_storage.path()).is_err());
    assert!(verify_safe_artifact_path("/etc/hosts", bk_storage.path()).is_err());
    assert!(
        verify_safe_artifact_path(sub_dir.to_str().ok_or("bad dir")?, bk_storage.path()).is_err()
    );

    let bk = build_pg_backup_router(state.clone(), ids.auth());
    assert_eq!(
        send(&bk, "GET", "/backup/overview", &[user], None).await?.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(&bk, "GET", "/backup/overview", &[admin], None)
            .await?
            .0,
        StatusCode::OK
    );
    let (st_run1, run1_body) =
        send(&bk, "POST", "/backup/run-now", &[admin], Some(json!({}))).await?;
    assert_eq!(st_run1, StatusCode::OK);
    let cancel_run_id = run1_body["id"]
        .as_str()
        .ok_or("missing run id")?
        .to_string();
    assert_eq!(
        send(&bk, "POST", "/backup/find", &[admin], Some(json!({})))
            .await?
            .0,
        StatusCode::OK
    );
    // /backup/test fails cleanly when pg_dump/pg_restore are missing OR traversal path is passed.
    assert_eq!(
        send(&bk, "POST", "/backup/test", &[admin], Some(json!({})))
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &bk,
            "POST",
            "/backup/test",
            &[admin],
            Some(json!({"config": {"path": "../../../etc"}}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // /backup/cancel transitions a queued run to 'cancelled' and rejects already-cancelled runs.
    assert_eq!(
        send(&bk, "POST", "/backup/cancel", &[admin], Some(json!({})))
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &bk,
            "POST",
            "/backup/cancel",
            &[admin],
            Some(json!({"backupRunId": Uuid::new_v4().to_string()}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (st_cancel, cancel_res) = send(
        &bk,
        "POST",
        "/backup/cancel",
        &[admin],
        Some(json!({"backupRunId": cancel_run_id})),
    )
    .await?;
    assert_eq!(st_cancel, StatusCode::OK);
    assert_eq!(cancel_res["status"], "cancelled");
    assert_eq!(cancel_res["isCancelled"], true);
    assert_eq!(
        send(
            &bk,
            "POST",
            "/backup/cancel",
            &[admin],
            Some(json!({"backupRunId": cancel_run_id}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // /backup/delete soft-deletes the cancelled run (no artifact on disk).
    let (st_del_cancel, del_cancel) = send(
        &bk,
        "POST",
        "/backup/delete",
        &[admin],
        Some(json!({"backupRunId": cancel_run_id})),
    )
    .await?;
    assert_eq!(st_del_cancel, StatusCode::OK);
    assert_eq!(del_cancel["deleted"], true);
    assert_eq!(del_cancel["artifactDeleted"], false);

    // Scheduled backup without tools transitions queued run through running -> failed.
    sqlx::query(
        r#"INSERT INTO "BackupSetting" (_id, version, "destinationType", "isEnabled", "nextBackupAt")
           VALUES ($1, 1, 'local', true, $2)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Utc::now() - ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;
    assert!(run_backups(&store, &bk_env_no_tools, Utc::now()).await? >= 2);

    // Install realistic pg_dump & pg_restore executable scripts handling --version, --format=custom, --list, --clean.
    let bk_dir = tempfile::TempDir::new()?;
    let bk_dump = bk_dir.path().join("pg_dump");
    let bk_rest = bk_dir.path().join("pg_restore");
    let dump_script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "pg_dump (PostgreSQL) 18.1"
  exit 0
fi
if [ "$PGDATABASE" = "empty_dump_db" ]; then
  exit 0
fi
printf "PGDMP\x01\x0e\x00oneuptime-dump-payload\n"
"#;
    let restore_script = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "pg_restore (PostgreSQL) 18.1"
  exit 0
fi
if [ "$1" = "--list" ]; then
  if [ ! -f "$2" ]; then
    echo "pg_restore: error: could not open input file" >&2
    exit 1
  fi
  echo "; Archive created"
  echo "1; 1259 16384 TABLE public Project postgres"
  echo "2; 1259 16385 TABLE public User postgres"
  exit 0
fi
has_db=0
for arg in "$@"; do
  case "$arg" in --dbname=*) has_db=1 ;; esac
  last="$arg"
done
if [ "$has_db" -ne 1 ]; then
  echo "pg_restore: error: one of -d/--dbname and -f/--file must be specified" >&2
  exit 1
fi
if [ ! -f "$last" ]; then
  echo "pg_restore: error: input file missing" >&2
  exit 1
fi
exit 0
"#;
    std::fs::write(&bk_dump, dump_script)?;
    std::fs::write(&bk_rest, restore_script)?;
    std::fs::set_permissions(&bk_dump, std::fs::Permissions::from_mode(0o755))?;
    std::fs::set_permissions(&bk_rest, std::fs::Permissions::from_mode(0o755))?;
    let bk_env = EnvSource::from_pairs([
        (
            BACKUP_POSTGRES_BIN_DIR_ENV,
            bk_dir.path().to_str().ok_or("bad tmp dir")?,
        ),
        (BACKUP_STORAGE_DIR_ENV, bk_storage_str),
    ]);
    store.set_backup_env(bk_env.clone());

    // /backup/test succeeds with real storage write/read/delete probe + tool selection!
    let (st_test, test_res) = send(&bk, "POST", "/backup/test", &[admin], Some(json!({}))).await?;
    assert_eq!(st_test, StatusCode::OK);
    assert_eq!(test_res["ok"], true);
    assert_eq!(test_res["toolVersion"], "18.1");

    // /backup/run-now + Backup:RunBackups executes pg_dump, writes real artifact file, sets location + size + manifest!
    let (st_rn, rn_body) = send(&bk, "POST", "/backup/run-now", &[admin], Some(json!({}))).await?;
    assert_eq!(st_rn, StatusCode::OK);
    let completed_backup_id = rn_body["id"].as_str().ok_or("missing run id")?.to_string();
    // Deleting an active run is refused until cancelled/finished.
    assert_eq!(
        send(
            &bk,
            "POST",
            "/backup/delete",
            &[admin],
            Some(json!({"backupRunId": completed_backup_id}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert!(run_backups(&store, &bk_env, Utc::now()).await? >= 1);

    // Verify real artifact exists on disk and /backup/restore-preview inspects its TOC via pg_restore --list!
    let (st_prev, prev_res) = send(
        &bk,
        "POST",
        "/backup/restore-preview",
        &[admin],
        Some(json!({"backupRunId": completed_backup_id})),
    )
    .await?;
    assert_eq!(st_prev, StatusCode::OK);
    assert_eq!(prev_res["ok"], true);
    assert_eq!(prev_res["tocEntries"], 2);
    assert!(prev_res["sizeInBytes"].as_u64().unwrap_or(0) > 0);
    let artifact_path = prev_res["location"]
        .as_str()
        .ok_or("missing artifact location")?
        .to_string();
    assert!(Path::new(&artifact_path).is_file());
    // Preview unknown run -> 400.
    assert_eq!(
        send(
            &bk,
            "POST",
            "/backup/restore-preview",
            &[admin],
            Some(json!({"backupRunId": Uuid::new_v4().to_string()}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // /backup/restore requires confirmation == "restore", runs real pg_restore, and records completed restore BackupRun!
    assert_eq!(
        send(
            &bk,
            "POST",
            "/backup/restore",
            &[admin],
            Some(json!({"backupRunId": completed_backup_id, "confirmation": "wrong"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &bk,
            "POST",
            "/backup/restore",
            &[admin],
            Some(json!({"backupRunId": Uuid::new_v4().to_string(), "confirmation": "restore"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (st_rest, rest_res) = send(
        &bk,
        "POST",
        "/backup/restore",
        &[admin],
        Some(json!({"backupRunId": completed_backup_id, "confirmation": "restore"})),
    )
    .await?;
    assert_eq!(st_rest, StatusCode::OK);
    assert_eq!(rest_res["status"], "succeeded");
    let restore_run_id = rest_res["backupRunId"]
        .as_str()
        .ok_or("missing restore run id")?
        .to_string();
    // Preview & restore on a non-backup (`kind = 'restore'`) run are rejected.
    assert_eq!(
        send(
            &bk,
            "POST",
            "/backup/restore-preview",
            &[admin],
            Some(json!({"backupRunId": restore_run_id}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &bk,
            "POST",
            "/backup/restore",
            &[admin],
            Some(json!({"backupRunId": restore_run_id, "confirmation": "restore"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Exercise queued restore runs in Backup:RunBackups (missing restoredBackupRunId, missing source location, and valid restore) + empty pg_dump failure!
    let bad_restore_missing_src = Uuid::new_v4();
    let empty_loc_backup = Uuid::new_v4();
    let bad_restore_no_loc = Uuid::new_v4();
    let ok_queued_restore = Uuid::new_v4();
    let completed_backup_uuid = Uuid::parse_str(&completed_backup_id)?;
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, "restoredBackupRunId", "startedAt")
           VALUES ($1, 1, 'restore', 'manual', 'queued', NULL, NOW()),
                  ($2, 1, 'backup', 'manual', 'succeeded', NULL, NOW()),
                  ($3, 1, 'restore', 'manual', 'queued', $2, NOW()),
                  ($4, 1, 'restore', 'manual', 'queued', $5, NOW())"#,
    )
    .bind(bad_restore_missing_src)
    .bind(empty_loc_backup)
    .bind(bad_restore_no_loc)
    .bind(ok_queued_restore)
    .bind(completed_backup_uuid)
    .execute(&pool)
    .await?;
    assert!(run_backups(&store, &bk_env, Utc::now()).await? >= 3);
    // Empty pg_dump output fails cleanly.
    let empty_dump_env = EnvSource::from_pairs([
        (
            BACKUP_POSTGRES_BIN_DIR_ENV,
            bk_dir.path().to_str().ok_or("bad tmp dir")?,
        ),
        (BACKUP_STORAGE_DIR_ENV, bk_storage_str),
        ("DATABASE_NAME", "empty_dump_db"),
    ]);
    let _ = send(&bk, "POST", "/backup/run-now", &[admin], Some(json!({}))).await?;
    assert!(run_backups(&store, &empty_dump_env, Utc::now()).await? >= 1);

    // /backup/restore fails cleanly (and marks restore row failed) when source backup has no artifact.
    assert_eq!(
        send(
            &bk,
            "POST",
            "/backup/restore",
            &[admin],
            Some(json!({"backupRunId": empty_loc_backup.to_string(), "confirmation": "restore"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // /backup/delete removes the actual artifact file on disk and soft-deletes the row; deleting unknown run -> 400.
    assert_eq!(
        send(
            &bk,
            "POST",
            "/backup/delete",
            &[admin],
            Some(json!({"backupRunId": Uuid::new_v4().to_string()}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (st_del, del_res) = send(
        &bk,
        "POST",
        "/backup/delete",
        &[admin],
        Some(json!({"backupRunId": completed_backup_id})),
    )
    .await?;
    assert_eq!(st_del, StatusCode::OK);
    assert_eq!(del_res["deleted"], true);
    assert_eq!(del_res["artifactDeleted"], true);
    assert!(!Path::new(&artifact_path).exists());
    // Deleting a run whose artifact file is already missing soft-deletes cleanly with artifactDeleted=false.
    let missing_artifact_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, location, "startedAt")
           VALUES ($1, 1, 'backup', 'manual', 'succeeded', $2, NOW())"#,
    )
    .bind(missing_artifact_run)
    .bind(&artifact_path)
    .execute(&pool)
    .await?;
    let (st_del_missing, del_missing) = send(
        &bk,
        "POST",
        "/backup/delete",
        &[admin],
        Some(json!({"backupRunId": missing_artifact_run.to_string()})),
    )
    .await?;
    assert_eq!(st_del_missing, StatusCode::OK);
    assert_eq!(del_missing["deleted"], true);
    assert_eq!(del_missing["artifactDeleted"], false);

    // ---- 7. CustomNotificationChannel Router + SSRF-Pinned Dispatch + Fan-Out Job ----
    let mock_hook = Router::new()
        .route("/hook", post(|| async { StatusCode::OK }))
        .route(
            "/redirect",
            post(|| async {
                (
                    StatusCode::FOUND,
                    [(header::LOCATION, "http://169.254.169.254/latest/meta-data/")],
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let hook_addr = listener.local_addr()?;
    let hook_srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_hook).await;
    });

    let ch_http = Uuid::new_v4();
    let ch_localhost = Uuid::new_v4();
    let ch_redirect = Uuid::new_v4();
    let ch_metadata = Uuid::new_v4();
    let ch_ipv6_loopback = Uuid::new_v4();
    let ch_file_scheme = Uuid::new_v4();
    let ch_invalid_url = Uuid::new_v4();
    let ch_dns_fail = Uuid::new_v4();
    let ch_unreachable = Uuid::new_v4();
    let ch_disabled = Uuid::new_v4();
    let ch_mqtt = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel"
           (_id, version, name, "webhookUrl", secret, "isEnabled", "pageEveryoneByDefault")
           VALUES ($1, 1, 'PagerHook', $2, 'sec1', true, true),
                  ($3, 1, 'LocalhostHook', $4, 'sec_lh', true, false),
                  ($5, 1, 'RedirectHook', $6, 'sec_redir', true, false),
                  ($7, 1, 'MetadataHook', 'http://169.254.169.254/latest/meta-data/', 'sec_meta', true, false),
                  ($8, 1, 'Ipv6LoopbackHook', 'http://[::1]:8080/hook', 'sec_v6', true, false),
                  ($9, 1, 'FileHook', 'file:///etc/passwd', 'sec_file', true, false),
                  ($10, 1, 'InvalidHook', 'not a valid url', 'sec_inv', true, false),
                  ($11, 1, 'DnsFailHook', 'http://nonexistent-host.invalid/hook', 'sec_dns', true, false),
                  ($12, 1, 'BadHook', 'http://127.0.0.1:1/unreachable', 'sec_bad', true, false),
                  ($13, 1, 'DisabledHook', NULL, 'sec2', false, false),
                  ($14, 1, 'MqttChan', NULL, 'sec3', true, false)"#,
    )
    .bind(ch_http)
    .bind(format!("http://{hook_addr}/hook"))
    .bind(ch_localhost)
    // Kept encrypted at rest, as the API stores it (with the store's secret while its
    // environment sets none); the others are as a release before stored them.
    .bind(ou_crypto::encrypt(
        &format!("http://localhost:{}/hook", hook_addr.port()),
        "secret",
    ))
    .bind(ch_redirect)
    .bind(format!("http://{hook_addr}/redirect"))
    .bind(ch_metadata)
    .bind(ch_ipv6_loopback)
    .bind(ch_file_scheme)
    .bind(ch_invalid_url)
    .bind(ch_dns_fail)
    .bind(ch_unreachable)
    .bind(ch_disabled)
    .bind(ch_mqtt)
    .execute(&pool)
    .await?;

    // Seed an existing UserNotificationRule for compliant_user_id + ch_http so fan-out exercises exists.is_some()!
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule"
           (_id, version, "projectId", "ruleType", "userId", "customNotificationChannelId", "notifyAfterMinutes")
           VALUES ($1, 1, $2, 'WhenUserIsOnCall', $3, $4, 0)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(compliant_user_id)
    .bind(ch_http)
    .execute(&pool)
    .await?;

    let cc = build_pg_custom_channel_router(state.clone(), ids.auth());
    let ck_val = encode_cluster_key_header_value(cluster_secret)?;
    let ck_hdr: Header = (CLUSTER_KEY_HEADER, Box::leak(ck_val.into_boxed_str()));
    assert_eq!(
        send(
            &cc,
            "POST",
            "/notification/custom-channel/send",
            &[],
            Some(
                json!({"customNotificationChannelId": ch_http.to_string(), "eventType":"Incident"})
            )
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    // Empty internal_service_secret -> 401.
    let no_sec_cc = build_pg_custom_channel_router(
        Arc::new(PgGovernanceApiState {
            is_billing_enabled: false,
            license: license.clone(),
            internal_service_secret: String::new(),
            store: store.clone(),
        }),
        ids.auth(),
    );
    assert_eq!(
        send(
            &no_sec_cc,
            "POST",
            "/notification/custom-channel/send",
            &[ck_hdr],
            Some(
                json!({"customNotificationChannelId": ch_http.to_string(), "eventType":"Incident"})
            )
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    // Default SsrfPolicy blocks loopback, cloud metadata, file://, invalid URL, and DNS failures!
    for blocked_id in [
        ch_http,
        ch_metadata,
        ch_ipv6_loopback,
        ch_file_scheme,
        ch_invalid_url,
        ch_dns_fail,
    ] {
        let (st_blk, blk_res) = send(
            &cc,
            "POST",
            "/notification/custom-channel/send",
            &[ck_hdr],
            Some(json!({"customNotificationChannelId": blocked_id.to_string(), "eventType":"Incident"})),
        )
        .await?;
        assert_eq!(st_blk, StatusCode::OK);
        assert_eq!(blk_res["ok"], false, "expected SSRF block for {blocked_id}");
    }
    // With explicit test allowlist for the local mock listener: IP, DNS-pinned localhost, non-followed 302 redirect, and unreachable port.
    store.set_webhook_ssrf_policy(SsrfPolicy {
        allowlist: [
            AllowlistEntry::parse(&hook_addr.ip().to_string()),
            AllowlistEntry::parse("localhost"),
        ]
        .into_iter()
        .flatten()
        .collect(),
        ..SsrfPolicy::default()
    });
    let (st, res) = send(
        &cc,
        "POST",
        "/notification/custom-channel/send",
        &[ck_hdr],
        Some(json!({"customNotificationChannelId": ch_http.to_string(), "eventType":"Incident", "payload": {"id": 1}})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["ok"], true);
    let (st_lh, lh_res) = send(
        &cc,
        "POST",
        "/notification/custom-channel/send",
        &[ck_hdr],
        Some(json!({"customNotificationChannelId": ch_localhost.to_string(), "eventType":"Incident"})),
    )
    .await?;
    assert_eq!(st_lh, StatusCode::OK);
    assert_eq!(lh_res["ok"], true);
    // Redirect to metadata IP is NOT followed (redirect::Policy::none() returns 302 with ok=false).
    let (st_redir, redir_res) = send(
        &cc,
        "POST",
        "/notification/custom-channel/send",
        &[ck_hdr],
        Some(
            json!({"customNotificationChannelId": ch_redirect.to_string(), "eventType":"Incident"}),
        ),
    )
    .await?;
    assert_eq!(st_redir, StatusCode::OK);
    assert_eq!(redir_res["ok"], false);
    assert_eq!(redir_res["statusCode"], 302);
    let (st, bad_res) = send(
        &cc,
        "POST",
        "/notification/custom-channel/send",
        &[ck_hdr],
        Some(json!({"customNotificationChannelId": ch_unreachable.to_string(), "eventType":"Incident"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bad_res["ok"], false);
    store.set_webhook_ssrf_policy(SsrfPolicy::default());
    assert_eq!(
        send(
            &cc,
            "POST",
            "/notification/custom-channel/send",
            &[ck_hdr],
            Some(
                json!({"customNotificationChannelId": ch_disabled.to_string(), "eventType":"Test"})
            )
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &cc,
            "POST",
            "/notification/custom-channel/send",
            &[ck_hdr],
            Some(json!({"customNotificationChannelId": ch_mqtt.to_string(), "eventType":"Test"}))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(&cc, "POST", "/notification/custom-channel/send", &[ck_hdr], Some(json!({"customNotificationChannelId": Uuid::new_v4().to_string(), "eventType":"Test"}))).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &cc,
            "POST",
            "/notification/custom-channel/send",
            &[ck_hdr],
            Some(json!({"customNotificationChannelId": "not-uuid", "eventType":"Test"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &cc,
            "POST",
            "/notification/custom-channel/send",
            &[ck_hdr],
            Some(json!({"customNotificationChannelId": ch_http.to_string(), "eventType":""}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        ou_ee::custom_channel_rules::add_custom_channels_to_everyones_rules(&pool, Utc::now())
            .await?
            .finished,
        1
    );
    hook_srv.abort();

    // ---- 8. Live AdminHealth Router (PG + ClickHouse + Valkey + Read-Only Query Console) ----
    // The job queue's own tables, which /queues and /queues/Worker/failed-jobs read.
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;

    let ah = build_pg_admin_health_router(state.clone(), ids.auth());
    assert_eq!(
        send(&ah, "GET", "/overview", &[user], None).await?.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    for path in [
        "/overview",
        "/queues",
        "/redis",
        "/queues/Worker/failed-jobs",
        "/clickhouse-cluster",
        "/clickhouse-telemetry-ingestion",
        "/clickhouse-telemetry-ingestion-by-project",
        "/postgres-cluster",
        "/postgres-activity",
    ] {
        assert_eq!(
            send(&ah, "GET", path, &[admin], None).await?.0,
            StatusCode::OK
        );
    }
    // /postgres-activity is JWT-only (refuses static master API key and non-admins) and requires InstanceHealth.
    assert_eq!(
        send(
            &ah,
            "GET",
            "/postgres-activity",
            &[ids.master_api_key()],
            None
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&ah, "GET", "/postgres-activity", &[user], None)
            .await?
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Exercise live activeQueries + blockedSessions on real PostgreSQL!
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS _test_pg_activity_lock (id INT PRIMARY KEY, val INT)"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO _test_pg_activity_lock (id, val) VALUES (1, 1) ON CONFLICT (id) DO NOTHING"#,
    )
    .execute(&pool)
    .await?;
    let mut blocker_tx = pool.begin().await?;
    sqlx::query("SELECT val FROM _test_pg_activity_lock WHERE id = 1 FOR UPDATE")
        .fetch_one(&mut *blocker_tx)
        .await?;
    let pool_for_blocked = pool.clone();
    let blocked_task = tokio::spawn(async move {
        let _ = sqlx::query("UPDATE _test_pg_activity_lock SET val = 2 WHERE id = 1")
            .execute(&pool_for_blocked)
            .await;
    });
    // Wait briefly until PostgreSQL records the blocked UPDATE in pg_stat_activity.
    let mut observed_activity = json!({});
    for _ in 0..30 {
        let (act_status, act_body) = send(&ah, "GET", "/postgres-activity", &[admin], None).await?;
        assert_eq!(act_status, StatusCode::OK);
        assert_eq!(act_body["connected"], true);
        if act_body["blockedSessions"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
        {
            observed_activity = act_body;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    blocker_tx.rollback().await?;
    let _ = blocked_task.await;
    sqlx::query("DROP TABLE IF EXISTS _test_pg_activity_lock")
        .execute(&pool)
        .await?;
    assert_eq!(observed_activity["connected"], true);
    assert!(observed_activity["activeQueries"]
        .as_array()
        .is_some_and(|rows| !rows.is_empty()));
    let blocked_rows = observed_activity["blockedSessions"]
        .as_array()
        .ok_or("blockedSessions missing")?;
    assert!(!blocked_rows.is_empty());
    assert!(blocked_rows[0]["blockedPid"].is_i64());
    assert!(blocked_rows[0]["blockingPid"].is_i64());
    assert!(blocked_rows[0]["blockedQuery"]
        .as_str()
        .is_some_and(|q| q.contains("_test_pg_activity_lock")));
    assert!(observed_activity["statementsAvailable"].is_boolean());
    assert!(observed_activity["topStatements"].is_array());
    assert!(observed_activity["vacuumProgress"].is_array());

    // Unit-verify all row formatters and pg_stat_statements available/unavailable mapping.
    assert_eq!(ACTIVITY_QUERY_TEXT_LENGTH, 500);
    let formatted_active = format_pg_active_query((
        10,
        Some("app".to_string()),
        Some(String::new()),
        Some("10.0.0.1".to_string()),
        Some("active".to_string()),
        None,
        None,
        Some(5),
        Some(6),
        Some("SELECT pg_sleep(10)".to_string()),
    ));
    assert_eq!(formatted_active["pid"], 10);
    assert!(formatted_active["applicationName"].is_null());
    assert_eq!(formatted_active["query"], "SELECT pg_sleep(10)");
    let formatted_blocked = format_pg_blocked_session((
        11,
        Some("app".to_string()),
        Some(30),
        Some("UPDATE a SET b = 1".to_string()),
        12,
        None,
        Some("idle in transaction".to_string()),
        None,
    ));
    assert_eq!(formatted_blocked["blockedPid"], 11);
    assert_eq!(formatted_blocked["blockingPid"], 12);
    assert!(formatted_blocked["blockingUser"].is_null());
    let (avail_ok, top_ok) = map_pg_statements_result(Ok(vec![(
        Some("SELECT * FROM x WHERE id = $1".to_string()),
        10,
        Some(150),
        Some(15.5),
        Some(40),
        10,
        Some(99.5),
    )]));
    assert!(avail_ok);
    assert_eq!(top_ok.len(), 1);
    assert_eq!(top_ok[0]["totalMilliseconds"], 150);
    assert_eq!(top_ok[0]["meanMilliseconds"], 15.5);
    assert_eq!(top_ok[0]["cacheHitRatio"], 99.5);
    let (avail_err, top_err) = map_pg_statements_result(Err(sqlx::Error::RowNotFound));
    assert!(!avail_err);
    assert!(top_err.is_empty());
    let formatted_vac = format_pg_vacuum_progress((
        13,
        Some("Log".to_string()),
        Some("scanning heap".to_string()),
        Some(100),
        Some(50),
        Some(50.0),
    ));
    assert_eq!(formatted_vac["pid"], 13);
    assert_eq!(formatted_vac["tableName"], "Log");
    assert_eq!(formatted_vac["percentScanned"], 50.0);
    // Read-only query console: verify real PG READ ONLY transaction + 30s timeout and CH readonly=2 + max_execution_time=30!
    let (st_ro, ro_res) = send(
        &ah,
        "POST",
        "/query/postgres",
        &[admin],
        Some(json!({"query": "SELECT current_setting('transaction_read_only') AS ro, current_setting('statement_timeout') AS st"})),
    )
    .await?;
    assert_eq!(st_ro, StatusCode::OK);
    assert_eq!(ro_res["success"], true);
    assert_eq!(ro_res["rows"][0]["ro"], "on");
    assert_eq!(ro_res["rows"][0]["st"], "30s");

    let (st, qres) = send(
        &ah,
        "POST",
        "/query/postgres",
        &[admin],
        Some(json!({"query": "SELECT 1::bigint AS big, 2::int AS small, true AS flag, NULL::text AS empty, 'hi'::text AS txt"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(qres["rows"].as_array().is_some_and(|r| !r.is_empty()));
    // A statement that fails answers 200 { success: false } with why, as Node's console does.
    let (st_missing, missing) = send(
        &ah,
        "POST",
        "/query/postgres",
        &[admin],
        Some(json!({"query": "SELECT * FROM nonexistent_table_xyz"})),
    )
    .await?;
    assert_eq!(st_missing, StatusCode::OK);
    assert_eq!(missing["success"], false);
    assert!(missing["error"]
        .as_str()
        .is_some_and(|e| e.contains("nonexistent_table_xyz")));
    let (st_ch, ch_res) = send(
        &ah,
        "POST",
        "/query/clickhouse",
        &[admin],
        Some(json!({"query": "SELECT getSetting('readonly') AS ro, getSetting('max_execution_time') AS t"})),
    )
    .await?;
    assert_eq!(st_ch, StatusCode::OK);
    assert_eq!(ch_res["rows"][0]["ro"].to_string().trim_matches('"'), "2");
    assert_eq!(ch_res["rows"][0]["t"].to_string().trim_matches('"'), "30");
    let (st_ch_missing, ch_missing) = send(
        &ah,
        "POST",
        "/query/clickhouse",
        &[admin],
        Some(json!({"query": "SELECT * FROM nonexistent_ch_table_xyz"})),
    )
    .await?;
    assert_eq!(st_ch_missing, StatusCode::OK);
    assert_eq!(ch_missing["success"], false);
    // Read-only mode refuses writes, more than one statement and the
    // functions that act on the server outside the transaction.
    for forbidden_sql in [
        r#"DELETE FROM "User""#,
        r#"EXPLAIN ANALYZE DELETE FROM "User""#,
        "SELECT pg_terminate_backend(1)",
        "SELECT setval('s', 1)",
        r#"SELECT 1; DROP TABLE "User""#,
    ] {
        let (status, refused) = send(
            &ah,
            "POST",
            "/query/postgres",
            &[admin],
            Some(json!({"query": forbidden_sql})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "should answer: {forbidden_sql}");
        assert_eq!(refused["success"], false, "should block: {forbidden_sql}");
    }
    // A plan that runs nothing but a read is allowed, as it is in Node.
    let (_, explained) = send(
        &ah,
        "POST",
        "/query/postgres",
        &[admin],
        Some(json!({"query": "EXPLAIN (ANALYZE) SELECT 1"})),
    )
    .await?;
    assert_eq!(explained["success"], true);
    assert_eq!(
        send(
            &ah,
            "POST",
            "/query/mysql",
            &[admin],
            Some(json!({"query": "SELECT 1"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Billing mode refuses read-only query console with 402.
    let billing_ah = build_pg_admin_health_router(
        Arc::new(PgGovernanceApiState {
            is_billing_enabled: true,
            license: license.clone(),
            internal_service_secret: cluster_secret.to_string(),
            store: store.clone(),
        }),
        ids.auth(),
    );
    assert_eq!(
        send(
            &billing_ah,
            "POST",
            "/query/postgres",
            &[admin],
            Some(json!({"query": "SELECT 1"}))
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );

    // Unlicensed state covers every feature-gate refusal across governance routers!
    let unlic_state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license: make_license_provider(false, false)?,
        internal_service_secret: cluster_secret.to_string(),
        store: store.clone(),
    });
    assert_eq!(
        send(
            &build_pg_audit_export_router(unlic_state.clone(), ids.auth()),
            "POST",
            "/audit-log-export/test",
            &[member1, tenant(p1)],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        send(
            &build_pg_audit_export_router(unlic_state.clone(), ids.auth()),
            "POST",
            "/audit-log-export/entries-lost-at",
            &[member1, tenant(p1)],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        send(
            &build_pg_audit_export_router(unlic_state.clone(), ids.auth()),
            "POST",
            "/audit-log-export/instance/test",
            &[admin],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        send(
            &build_pg_session_length_router(unlic_state.clone(), ids.auth()),
            "POST",
            "/session-length/preview",
            &[admin],
            Some(json!({"sessionLengthInMinutes": 60}))
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        send(
            &build_pg_help_and_support_router(unlic_state.clone(), ids.auth()),
            "GET",
            "/global-config/help-and-support/links",
            &[user],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &build_pg_help_and_support_router(unlic_state.clone(), ids.auth()),
            "POST",
            "/global-config/help-and-support",
            &[admin],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        send(
            &build_pg_backup_router(unlic_state.clone(), ids.auth()),
            "POST",
            "/backup/run-now",
            &[admin],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        send(
            &build_pg_backup_router(unlic_state.clone(), ids.auth()),
            "POST",
            "/backup/test",
            &[admin],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        send(
            &build_pg_admin_health_router(unlic_state.clone(), ids.auth()),
            "GET",
            "/overview",
            &[admin],
            None
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );

    // Closed-pool DB errors & degraded overview & cache=None redis snapshot.
    let closed_store = Arc::new(PgGovernanceStore::new(closed_pool().await, ch, None));
    let closed_state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license,
        internal_service_secret: cluster_secret.to_string(),
        store: closed_store,
    });
    assert_eq!(
        send(
            &build_pg_white_label_router(closed_state.clone(), ids.auth()),
            "GET",
            "/branding/settings",
            &[admin],
            None
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        send(
            &build_pg_white_label_router(closed_state.clone(), ids.auth()),
            "GET",
            "/branding/logo",
            &[],
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    let closed_ah = build_pg_admin_health_router(closed_state, ids.auth());
    assert_eq!(
        send(&closed_ah, "GET", "/overview", &[admin], None)
            .await?
            .0,
        StatusCode::OK
    );
    assert_eq!(
        send(&closed_ah, "GET", "/redis", &[admin], None).await?.0,
        StatusCode::OK
    );
    let (closed_cluster_status, closed_cluster) =
        send(&closed_ah, "GET", "/postgres-cluster", &[admin], None).await?;
    assert_eq!(closed_cluster_status, StatusCode::OK);
    assert_eq!(closed_cluster["connected"], false);
    let (closed_act_status, closed_act_body) =
        send(&closed_ah, "GET", "/postgres-activity", &[admin], None).await?;
    assert_eq!(closed_act_status, StatusCode::OK);
    assert_eq!(
        closed_act_body,
        json!({
            "connected": false,
            "activeQueries": [],
            "blockedSessions": [],
            "statementsAvailable": false,
            "topStatements": [],
            "vacuumProgress": [],
        })
    );
    // Unlicensed /postgres-activity returns 402 Payment Required (#14478 Finding 5).
    assert_eq!(
        send(
            &build_pg_admin_health_router(unlic_state.clone(), ids.auth()),
            "GET",
            "/postgres-activity",
            &[admin],
            None,
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );

    // Empty GlobalConfig fallback in load_branding().
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    assert!(store.load_branding().await?.product_name.is_none());
    Ok(())
}

#[derive(Debug, Default)]
struct TestGovernanceMailer {
    sent: Mutex<Vec<(String, String)>>,
}

#[async_trait]
impl BillingMailer for TestGovernanceMailer {
    async fn send_template(
        &self,
        recipient: &str,
        subject: &str,
        _template: &str,
        _vars: Map<String, Value>,
        _project_id: Option<Uuid>,
    ) -> Result<(), String> {
        self.sent
            .lock()
            .push((recipient.to_string(), subject.to_string()));
        Ok(())
    }
}

async fn send_raw(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[Header],
    body: Vec<u8>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = builder.body(Body::from(body))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, val))
}

/// People's saved sign-in settings, cleared (Node's `recordSignInSettingsCleared`, #9762): an
/// Update of each person by whoever cleared it, in every project they are a member of that
/// records audit logs - and in no other, nor for a clear that removed nothing.
#[tokio::test]
async fn sign_in_settings_cleared_are_recorded_in_each_of_the_persons_projects() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let project = |name: &'static str, records: bool| {
        let pool = pool.clone();
        async move {
            let (project, team) = (Uuid::new_v4(), Uuid::new_v4());
            sqlx::query(
                r#"INSERT INTO "Project" (_id, version, name, slug, "enableAuditLogs", "auditLogsRetentionInDays")
                   VALUES ($1, 1, $2, $2, $3, 30)"#,
            )
            .bind(project)
            .bind(name)
            .bind(records)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "Team" (_id, version, "projectId", name, slug)
                   VALUES ($1, 1, $2, 'Members', $3)"#,
            )
            .bind(team)
            .bind(project)
            .bind(format!("team-{name}"))
            .execute(&pool)
            .await?;
            Ok::<(Uuid, Uuid), sqlx::Error>((project, team))
        }
    };
    let alpha = project("alpha", true).await?;
    let beta = project("beta", true).await?;
    let quiet = project("quiet", false).await?;
    let person = |name: Option<&'static str>, email: &'static str| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "User" (_id, version, name, email, slug) VALUES ($1, 1, $2, $3, $3)"#,
            )
            .bind(id)
            .bind(name)
            .bind(email)
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(id)
        }
    };
    let admin = person(Some("Ada Admin"), "ada@acme.test").await?;
    let olive = person(Some("Olive Operator"), "olive@acme.test").await?;
    let nameless = person(None, "nameless@acme.test").await?;
    let outsider = person(Some("Otto"), "otto@acme.test").await?;
    for ((project, team), user, has_joined) in [
        (alpha, olive, true),
        (beta, olive, true),
        (quiet, olive, true),
        (alpha, nameless, true),
        // Invited, and not a member yet.
        (beta, nameless, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team)
        .bind(user)
        .bind(has_joined)
        .execute(&pool)
        .await?;
    }
    let removed = json!([
        { "field": "password", "oldValue": "[REDACTED]", "newValue": null },
        { "field": "backupCodes", "oldValue": 8, "newValue": 0 },
    ]);
    let cleared = |user_id: Uuid, changes: &Value| SignInSettingsClearedAudit {
        user_id,
        cleared_by_user_id: admin,
        changes: changes.as_array().cloned().unwrap_or_default(),
    };
    let events = [
        cleared(olive, &removed),
        cleared(nameless, &removed),
        cleared(outsider, &removed),
        cleared(olive, &json!([])),
    ];

    let license = make_license_provider(true, false)?;
    let recorder = PgAuditLogRecorder::new(pool.clone(), ch.clone(), license, false);
    let emitter: &dyn AuditEmitter = &recorder;
    emitter.record_sign_in_settings_cleared(&events).await;

    let rows: Vec<Value> = ch
        .query_json_rows(
            "SELECT toString(projectId) AS projectId, resourceType, toString(resourceId) AS resourceId, \
             resourceName, rootResourceType, toString(rootResourceId) AS rootResourceId, action, \
             toString(userId) AS userId, userName, userEmail, userType, changes \
             FROM AuditLogV2 ORDER BY resourceName, projectId",
        )
        .await?;
    let mut recorded: Vec<(String, String)> = Vec::new();
    for row in &rows {
        recorded.push((
            row["resourceName"].as_str().unwrap_or_default().to_string(),
            row["projectId"].as_str().unwrap_or_default().to_string(),
        ));
        assert_eq!(
            (
                &row["resourceType"],
                &row["rootResourceType"],
                &row["action"]
            ),
            (&json!("User"), &json!("User"), &json!("Update"))
        );
        assert_eq!(row["resourceId"], row["rootResourceId"]);
        assert_eq!(row["userId"], admin.to_string());
        assert_eq!(row["userName"], "Ada Admin");
        assert_eq!(row["userEmail"], "ada@acme.test");
        let changes: Value = match &row["changes"] {
            Value::String(text) => serde_json::from_str(text)?,
            other => other.clone(),
        };
        assert_eq!(changes, removed);
    }
    let mut olives = [alpha.0.to_string(), beta.0.to_string()];
    olives.sort();
    assert_eq!(
        recorded,
        [
            ("Olive Operator".to_string(), olives[0].clone()),
            ("Olive Operator".to_string(), olives[1].clone()),
            ("nameless@acme.test".to_string(), alpha.0.to_string()),
        ]
    );

    // Clears that leave nobody to record - somebody in no project that records audit logs, and
    // a clear that removed nothing - write no entry.
    let nobody = [cleared(outsider, &removed), cleared(olive, &json!([]))];
    assert_eq!(
        recorder
            .record_people_s_sign_in_settings_cleared(&nobody, Utc::now())
            .await?,
        0
    );
    let after: Vec<Value> = ch
        .query_json_rows("SELECT toString(resourceId) AS resourceId FROM AuditLogV2")
        .await?;
    assert_eq!(after.len(), rows.len());

    // A database that cannot be read costs the clear nothing: it is logged.
    pool.close().await;
    emitter.record_sign_in_settings_cleared(&events).await;
    Ok(())
}

#[tokio::test]
async fn pg_governance_audit_fallback_and_export_edge_paths() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let now = Utc::now();

    // 1. Pure helper edge paths: custom resource name column, reported column redaction, and safe artifact path.
    let mut ex_row = Map::new();
    ex_row.insert("message".to_string(), json!("NullPointerException"));
    let (_, res_name, _, _) = resolve_audit_resource_metadata(
        find_table("TelemetryException"),
        "TelemetryException",
        "ex-1",
        Some(&ex_row),
    );
    assert_eq!(res_name.as_deref(), Some("NullPointerException"));

    let mut host_before = Map::new();
    host_before.insert("cpuCores".to_string(), json!(4));
    let mut host_after = Map::new();
    host_after.insert("cpuCores".to_string(), json!(8));
    let changes = build_redacted_audit_changes(
        "Update",
        find_table("Host"),
        Some(&host_before),
        Some(&host_after),
    );
    assert_eq!(changes.len(), 0);
    assert!(
        resolve_safe_backup_artifact_path(Path::new("/tmp"), Uuid::nil())
            .to_string_lossy()
            .contains("backup-")
    );

    // 2. Seed two projects (one audit-enabled, one audit-disabled) + a user belonging to the disabled project.
    let pid = Uuid::new_v4();
    let disabled_pid = Uuid::new_v4();
    let mon_id = Uuid::new_v4();
    let uid = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "enableAuditLogs")
           VALUES ($1, 1, 'AudProj', 'aud-proj', true),
                  ($2, 1, 'DisProj', 'dis-proj', false)"#,
    )
    .bind(pid)
    .bind(disabled_pid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug, "isMasterAdmin")
           VALUES ($1, 1, 'dis-member@acme.test', 'dis-member', false)"#,
    )
    .bind(uid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug, "isPermissionsEditable", "isTeamDeleteable", "shouldHaveAtLeastOneMember", "isTeamEditable")
           VALUES ($1, 1, $2, 'T', 'team-dis-proj', true, true, true, true)"#,
    )
    .bind(team_id)
    .bind(disabled_pid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(disabled_pid)
    .bind(team_id)
    .bind(uid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Label" (_id, version, "projectId", name, slug, color)
           VALUES ($1, 1, $2, 'Same', 'same-label', '#ff0000')"#,
    )
    .bind(mon_id)
    .bind(pid)
    .execute(&pool)
    .await?;

    // 3. PgAuditLogRecorder edge paths:
    //    - a session's event with no project that records audit logs -> 0, before any row is
    //      built (the empty write is sign_in_settings_cleared_are_recorded_in_each_of_the_persons_projects')
    //    - exempt table (881), excluded op (885), empty update changes (916)
    //    - dead ClickHouse -> durable PgJobQueue AuditLogWrite fallback (845-856)
    let license = make_license_provider(true, false)?;
    let recorder = PgAuditLogRecorder::new(pool.clone(), ch.clone(), license.clone(), false);
    assert_eq!(
        recorder
            .record_session_event(
                &SessionAuditEvent::new(
                    SessionAuditAction::SignIn,
                    Uuid::new_v4(),
                    SessionOwner::User { user_id: uid },
                ),
                now,
            )
            .await?,
        0
    );

    assert!(
        !recorder
            .record_event(
                &AuditEvent {
                    table_name: "EmailLog".to_string(),
                    operation: "create".to_string(),
                    record_id: Uuid::new_v4().to_string(),
                    tenant_id: Some(pid.to_string()),
                    user_id: None,
                    actor_type: "User".to_string(),
                    actor_id: None,
                    api_key_name: None,
                    mcp_client_name: None,
                    workflow_name: None,
                },
                now,
            )
            .await?
    );
    assert!(
        !recorder
            .record_event(
                &AuditEvent {
                    table_name: "InventoryItem".to_string(),
                    operation: "create".to_string(),
                    record_id: Uuid::new_v4().to_string(),
                    tenant_id: Some(pid.to_string()),
                    user_id: None,
                    actor_type: "User".to_string(),
                    actor_id: None,
                    api_key_name: None,
                    mcp_client_name: None,
                    workflow_name: None,
                },
                now,
            )
            .await?
    );
    let label_json: Value =
        sqlx::query_scalar(r#"SELECT to_jsonb(l) FROM "Label" l WHERE _id = $1"#)
            .bind(mon_id)
            .fetch_one(&pool)
            .await?;
    let same_before = label_json.as_object().cloned().unwrap_or_default();
    assert!(
        !recorder
            .record_event_with_before(
                &AuditEvent {
                    table_name: "Label".to_string(),
                    operation: "update".to_string(),
                    record_id: mon_id.to_string(),
                    tenant_id: Some(pid.to_string()),
                    user_id: None,
                    actor_type: "User".to_string(),
                    actor_id: None,
                    api_key_name: None,
                    mcp_client_name: None,
                    workflow_name: None,
                },
                Some(&same_before),
                now,
            )
            .await?
    );

    // Seed ClickHouse with 1 settled-but-recent audit row (60s old: > settle window, < 5m object flush window).
    assert!(
        recorder
            .record_event(
                &AuditEvent {
                    table_name: "Label".to_string(),
                    operation: "create".to_string(),
                    record_id: mon_id.to_string(),
                    tenant_id: Some(pid.to_string()),
                    user_id: None,
                    actor_type: "User".to_string(),
                    actor_id: None,
                    api_key_name: None,
                    mcp_client_name: None,
                    workflow_name: None,
                },
                now - ChronoDuration::seconds(60),
            )
            .await?
    );

    // Dead ClickHouse fallback into durable PgJobQueue AuditLogWrite (845-856):
    // first BEFORE ou_jobs table exists -> hits fallback enqueue Err (853-855),
    // then AFTER ensure_schema() -> hits durable enqueue Ok (845-856)!
    let dead_ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let fallback_recorder =
        PgAuditLogRecorder::new(pool.clone(), dead_ch.clone(), license.clone(), false);
    let ev_fallback = AuditEvent {
        table_name: "Label".to_string(),
        operation: "create".to_string(),
        record_id: mon_id.to_string(),
        tenant_id: Some(pid.to_string()),
        user_id: None,
        actor_type: "User".to_string(),
        actor_id: None,
        api_key_name: None,
        mcp_client_name: None,
        workflow_name: None,
    };
    assert!(fallback_recorder
        .record_event(&ev_fallback, now)
        .await
        .is_err());
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    assert!(fallback_recorder.record_event(&ev_fallback, now).await?);

    // 4. Local mock webhook & S3 server for /audit-log-export/test overrides and S3 flush test.
    let hook_app = Router::new()
        .route("/hook", post(|| async { StatusCode::OK }))
        .route(
            "/s3/{bucket}/{*key}",
            axum::routing::put(|| async { StatusCode::OK }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let hook_addr = listener.local_addr()?;
    let hook_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, hook_app).await;
    });

    let cache = Arc::new(LocalCacheBackend::new(64));
    let store = Arc::new(PgGovernanceStore::new(
        pool.clone(),
        ch.clone(),
        Some(cache.clone()),
    ));
    store.set_webhook_ssrf_policy(SsrfPolicy {
        allowlist: [AllowlistEntry::parse(&hook_addr.ip().to_string())]
            .into_iter()
            .flatten()
            .collect(),
        ..SsrfPolicy::default()
    });

    // Seed AuditLogExport rows covering:
    //  a) undecryptable secrets (1902-1904)
    //  b) keyset cursor (lastExportedCreatedAt + lastExportedAuditLogId) with 0 newer rows (1917-1919, 1947-1956)
    //  c) startAt in future -> 0 rows (1924, 1947-1956)
    //  d) s3 object storage destination with fresh (< 5m) row -> waits for flush window (1961-1968)
    let exp_bad_sec = Uuid::new_v4();
    let exp_cursor = Uuid::new_v4();
    let exp_future = Uuid::new_v4();
    let exp_s3_wait = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AuditLogExport"
           (_id, version, "projectId", name, "destinationType", config, secrets, "isEnabled",
            "schemaVersion", "cursorCreatedAt", "cursorEntryId", "startsAt")
           VALUES
           ($1, 1, NULL, 'BadSec', 'webhook', $5, 'not-valid-json', true, 3, NULL, NULL, NULL),
           ($2, 1, NULL, 'CursorExp', 'webhook', $5, '{}', true, 3, $6, $7, NULL),
           ($3, 1, NULL, 'FutureStart', 'webhook', $5, '{}', true, 3, NULL, NULL, $8),
           ($4, 1, NULL, 'S3Wait', 's3-compatible', $10, '{"secretAccessKey":"b"}', true, 3, NULL, NULL, $9)"#,
    )
    .bind(exp_bad_sec)
    .bind(exp_cursor)
    .bind(exp_future)
    .bind(exp_s3_wait)
    .bind(json!({ "url": format!("http://{hook_addr}/hook") }))
    .bind(now + ChronoDuration::minutes(5))
    .bind(Uuid::nil())
    .bind(now + ChronoDuration::minutes(5))
    .bind(now - ChronoDuration::minutes(5))
    .bind(json!({
        "bucket": "b",
        "region": "us-east-1",
        "endpoint": format!("http://{hook_addr}/s3"),
        "accessKeyId": "a",
    }))
    .execute(&pool)
    .await?;

    let semaphore = Semaphore::in_process();
    let _ = store
        .run_pending_audit_exports(audit_export_options(&semaphore), now)
        .await?;
    // Past the five-minute wait, the S3 export sends what it has.
    let _ = store
        .run_pending_audit_exports(
            audit_export_options(&semaphore),
            now + ChronoDuration::minutes(10),
        )
        .await?;

    // An audit log that cannot be read fails the run, saying so.
    let dead_store = PgGovernanceStore::new(pool.clone(), dead_ch, Some(cache));
    let dead_run = dead_store
        .run_pending_audit_exports(audit_export_options(&semaphore), now)
        .await?;
    assert!(dead_run.failed > 0);

    // 5. /audit-log-export/test and /audit-log-export/instance/test edge branches.
    let ids = Identities::new();
    let admin = ids.master_admin()?;
    let proj_str = ids.known_project(&pid.to_string());
    let proj_owner = ids.member(proj_str, &["ProjectOwner"])?;
    let bad_proj_str = ids.known_project("not-a-uuid");
    let bad_proj_member = ids.member(bad_proj_str, &["ProjectOwner"])?;

    let api_state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license,
        internal_service_secret: "sec".to_string(),
        store: store.clone(),
    });
    let ae = build_pg_audit_export_router(api_state, ids.auth());

    // Empty body (3431) & invalid JSON (3434).
    assert_eq!(
        send_raw(
            &ae,
            "POST",
            "/audit-log-export/instance/test",
            &[admin],
            Vec::new()
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_raw(
            &ae,
            "POST",
            "/audit-log-export/instance/test",
            &[admin],
            b"{invalid".to_vec()
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Nonexistent exportId (3452-3455).
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/instance/test",
            &[admin],
            Some(json!({ "exportId": Uuid::new_v4().to_string() }))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Project-scoped test pointing at an instance-scoped export -> 422 (3458-3461).
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/test",
            &[proj_owner, tenant(proj_str)],
            Some(json!({ "exportId": exp_cursor.to_string() }))
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Valid exportId with config patch & schemaVersion override (3467-3468, 3477).
    let (st_ok, ok_body) = send(
        &ae,
        "POST",
        "/audit-log-export/instance/test",
        &[admin],
        Some(json!({
            "exportId": exp_cursor.to_string(),
            "config": { "url": format!("http://{hook_addr}/hook") },
            "schemaVersion": 2,
        })),
    )
    .await?;
    assert_eq!(st_ok, StatusCode::OK);
    assert_eq!(ok_body["ok"], json!(true));
    // Inline destinationType with schemaVersion override + unreachable target -> 400 ok=false (3495, 3525-3534).
    let (st_fail, fail_body) = send(
        &ae,
        "POST",
        "/audit-log-export/instance/test",
        &[admin],
        Some(json!({
            "destinationType": "webhook",
            "config": { "url": "http://127.0.0.1:1/unreachable" },
            "schemaVersion": 2,
        })),
    )
    .await?;
    assert_eq!(st_fail, StatusCode::BAD_REQUEST);
    assert_eq!(fail_body["ok"], json!(false));
    // Invalid non-UUID project header on /audit-log-export/test -> 400 (3553).
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/test",
            &[bad_proj_member, tenant(bad_proj_str)],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    hook_handle.abort();
    Ok(())
}

#[tokio::test]
async fn pg_governance_offsite_s3_clickhouse_backup_drill_restore_and_retention() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();

    // 1. Mock HTTP server implementing both S3-compatible object storage and ClickHouse SQL endpoint.
    type MockObjects = Arc<RwLock<BTreeMap<String, Vec<u8>>>>;
    let objects: MockObjects = Arc::new(RwLock::new(BTreeMap::new()));
    let s3_ch_app = Router::new()
        .route("/", post(|| async { (StatusCode::OK, "OK") }))
        .route(
            "/s3/{bucket}",
            get(
                |State(objs): State<MockObjects>,
                 AxumPath(bucket): AxumPath<String>,
                 Query(q): Query<BTreeMap<String, String>>| async move {
                    if bucket == "fail-list" {
                        return (StatusCode::INTERNAL_SERVER_ERROR, String::new());
                    }
                    let prefix = q.get("prefix").cloned().unwrap_or_default();
                    let mut xml = String::from("<ListBucketResult>");
                    for k in objs.read().keys().filter(|k| k.starts_with(&prefix)) {
                        xml.push_str(&format!("<Contents><Key>{k}</Key></Contents>"));
                    }
                    // Include a phantom manifest key so discover_offsite_backups exercises get_bytes Err!
                    if prefix == "backups/" {
                        xml.push_str(
                            "<Contents><Key>backups/2026-06-03T00-00-00Z-missing/manifest.json</Key></Contents>",
                        );
                    }
                    xml.push_str("</ListBucketResult>");
                    (StatusCode::OK, xml)
                },
            ),
        )
        .route(
            "/s3/{bucket}/{*key}",
            get(
                |State(objs): State<MockObjects>,
                 AxumPath((_b, key)): AxumPath<(String, String)>| async move {
                    match objs.read().get(&key).cloned() {
                        Some(b) => (StatusCode::OK, b),
                        None => (StatusCode::NOT_FOUND, Vec::new()),
                    }
                },
            )
            .put(
                |State(objs): State<MockObjects>,
                 AxumPath((_b, key)): AxumPath<(String, String)>,
                 body: Bytes| async move {
                    objs.write().insert(key, body.to_vec());
                    StatusCode::OK
                },
            )
            .delete(
                |State(objs): State<MockObjects>,
                 AxumPath((_b, key)): AxumPath<(String, String)>| async move {
                    objs.write().remove(&key);
                    StatusCode::NO_CONTENT
                },
            ),
        )
        .with_state(objects.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let srv_addr = listener.local_addr()?;
    let srv_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, s3_ch_app).await;
    });

    // 2. Realistic pg_dump & pg_restore executable scripts in a TempDir.
    let bk_dir = tempfile::TempDir::new()?;
    let local_storage_dir = tempfile::TempDir::new()?;
    let bk_dump = bk_dir.path().join("pg_dump");
    let bk_rest = bk_dir.path().join("pg_restore");
    std::fs::write(
        &bk_dump,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"pg_dump (PostgreSQL) 18.1\"; exit 0; fi\nprintf \"PGDMP\\x01\\x0e\\x00s3-backup-bytes\\n\"\n",
    )?;
    std::fs::write(
        &bk_rest,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"pg_restore (PostgreSQL) 18.1\"; exit 0; fi\nif [ \"$1\" = \"--list\" ]; then echo \"1; TABLE public Project\"; exit 0; fi\nexit 0\n",
    )?;
    std::fs::set_permissions(&bk_dump, std::fs::Permissions::from_mode(0o755))?;
    std::fs::set_permissions(&bk_rest, std::fs::Permissions::from_mode(0o755))?;

    let mock_ch = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{srv_addr}")))?;
    let store = Arc::new(PgGovernanceStore::new(
        pool.clone(),
        mock_ch,
        Some(Arc::new(LocalCacheBackend::new(64))),
    ));
    let mailer = Arc::new(TestGovernanceMailer::default());
    store.set_mailer(Some(mailer.clone()));
    let bk_env = EnvSource::from_pairs([
        (
            BACKUP_POSTGRES_BIN_DIR_ENV,
            bk_dir.path().to_str().ok_or("bad bin dir")?,
        ),
        (
            BACKUP_STORAGE_DIR_ENV,
            local_storage_dir.path().to_str().ok_or("bad storage dir")?,
        ),
    ]);
    store.set_backup_env(bk_env.clone());

    // Seed a master admin user so notify_backup_failure sends email (2216-2241).
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug, "isMasterAdmin")
           VALUES ($1, 1, 'master-backup@acme.test', 'master-backup', true)"#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    // Seed BackupSetting pointing at Mock S3 + ClickHouse enabled + 1-day retention.
    let s3_endpoint = format!("http://{srv_addr}/s3");
    let setting_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupSetting"
           (_id, version, "isEnabled", "destinationType", config, secrets, "retentionInDays",
            "includesClickhouse", frequency, "timeOfDay", "dayOfWeek", "isDrillEnabled")
           VALUES ($1, 1, true, 's3-compatible', $2, $3, 1, true, 'daily', '02:00', 0, true)"#,
    )
    .bind(setting_id)
    .bind(json!({
        "bucket": "bk",
        "region": "us-east-1",
        "endpoint": s3_endpoint,
        "accessKeyId": "ak",
        "folder": "backups/",
    }))
    .bind(r#"{"secretAccessKey":"sk"}"#)
    .execute(&pool)
    .await?;

    // Pre-seed Mock S3 objects:
    // - expired backup folder (retention pruning)
    // - non-backup folder + top-level file (retention filter edges)
    // - untracked valid manifest + corrupt JSON manifest (/backup/find discovery)
    let dr_id = Uuid::new_v4();
    {
        let mut w = objects.write();
        w.insert(
            "backups/20200101T000000Z-a1b2c3d4/postgres.dump".to_string(),
            b"expired".to_vec(),
        );
        w.insert(
            "backups/not-a-backup/readme.txt".to_string(),
            b"ignore".to_vec(),
        );
        w.insert("backups/top-level.txt".to_string(), b"ignore".to_vec());
        w.insert(
            "backups/2026-06-01T00-00-00Z-dr/manifest.json".to_string(),
            serde_json::to_vec(&json!({
                "backupId": dr_id.to_string(),
                "name": "2026-06-01T00-00-00Z-dr",
                "startedAt": now.to_rfc3339(),
                "finishedAt": now.to_rfc3339(),
                "postgres": { "sizeInBytes": 128 },
            }))?,
        );
        w.insert(
            "backups/2026-06-02T00-00-00Z-bad/manifest.json".to_string(),
            b"{bad-json".to_vec(),
        );
    }

    let ids = Identities::new();
    let admin = ids.master_admin()?;
    let license = make_license_provider(true, false)?;
    let api_state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license,
        internal_service_secret: "sec".to_string(),
        store: store.clone(),
    });
    let bk = build_pg_backup_router(api_state, ids.auth());

    // 3. POST /backup/test with explicit destinationType (3797).
    let (st_test, test_body) = send(
        &bk,
        "POST",
        "/backup/test",
        &[admin],
        Some(json!({ "destinationType": "s3-compatible" })),
    )
    .await?;
    assert_eq!(st_test, StatusCode::OK);
    assert_eq!(test_body["ok"], json!(true));

    // 4. Drill when NO succeeded backup exists fails & notifies master admin via mailer (2216-2241, 2499).
    store
        .create_backup_run("drill", "manual", None, now)
        .await?;
    let _ = run_backups(&store, &bk_env, now).await?;
    assert!(!mailer.sent.lock().is_empty());

    // 5. Execute S3 + ClickHouse backup -> uploads dump & manifest, runs ClickHouse BACKUP, prunes expired folder!
    let backup_created = store
        .create_backup_run("backup", "manual", None, now)
        .await?;
    let backup_run_id = Uuid::parse_str(backup_created["id"].as_str().ok_or("no run id")?)?;
    assert!(run_backups(&store, &bk_env, now).await? >= 1);
    assert!(!objects
        .read()
        .contains_key("backups/20200101T000000Z-a1b2c3d4/postgres.dump"));

    // 6. Execute S3 restore drill -> downloads from S3, verifies SHA-256, runs pg_restore --list (2399-2417, 2483-2522, 2555-2556).
    let drill_created = store
        .create_backup_run("drill", "manual", None, now)
        .await?;
    let drill_id = Uuid::parse_str(drill_created["id"].as_str().ok_or("no drill id")?)?;
    assert!(run_backups(&store, &bk_env, now).await? >= 1);
    let drill_status: String =
        sqlx::query_scalar(r#"SELECT status FROM "BackupRun" WHERE _id = $1"#)
            .bind(drill_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(drill_status, "succeeded");

    // 7. Execute S3 + ClickHouse restore -> downloads from S3, runs pg_restore + ClickHouse RESTORE (2440-2469).
    let restore_created = store
        .create_backup_run("restore", "manual", None, now)
        .await?;
    let restore_id = Uuid::parse_str(restore_created["id"].as_str().ok_or("no restore id")?)?;
    sqlx::query(r#"UPDATE "BackupRun" SET "restoredBackupRunId" = $2 WHERE _id = $1"#)
        .bind(restore_id)
        .bind(backup_run_id)
        .execute(&pool)
        .await?;
    assert!(run_backups(&store, &bk_env, now).await? >= 1);
    let restore_status: String =
        sqlx::query_scalar(r#"SELECT status FROM "BackupRun" WHERE _id = $1"#)
            .bind(restore_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(restore_status, "succeeded");

    // 7b. ClickHouse backup & restore error paths (2307, 2466) + S3 restore with NULL manifest (2414).
    let dead_ch_store = Arc::new(PgGovernanceStore::new(
        pool.clone(),
        ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?,
        Some(Arc::new(LocalCacheBackend::new(64))),
    ));
    dead_ch_store.set_backup_env(bk_env.clone());
    dead_ch_store
        .create_backup_run("backup", "manual", None, now)
        .await?;
    let _ = run_backups(&dead_ch_store, &bk_env, now).await?;
    let ch_rest_fail = dead_ch_store
        .create_backup_run("restore", "manual", None, now)
        .await?;
    let ch_rest_fail_id = Uuid::parse_str(ch_rest_fail["id"].as_str().ok_or("no id")?)?;
    sqlx::query(r#"UPDATE "BackupRun" SET "restoredBackupRunId" = $2 WHERE _id = $1"#)
        .bind(ch_rest_fail_id)
        .bind(backup_run_id)
        .execute(&pool)
        .await?;
    let _ = run_backups(&dead_ch_store, &bk_env, now).await?;

    // S3 restore when source backup has manifest = NULL (covers 2414: no sha256 to verify).
    let s3_loc: String = sqlx::query_scalar(r#"SELECT location FROM "BackupRun" WHERE _id = $1"#)
        .bind(backup_run_id)
        .fetch_one(&pool)
        .await?;
    let no_manifest_src = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, location, manifest)
           VALUES ($1, 1, 'backup', 'manual', 'succeeded', $2, NULL)"#,
    )
    .bind(no_manifest_src)
    .bind(&s3_loc)
    .execute(&pool)
    .await?;
    let no_m_rest = store
        .create_backup_run("restore", "manual", None, now)
        .await?;
    let no_m_rest_id = Uuid::parse_str(no_m_rest["id"].as_str().ok_or("no id")?)?;
    sqlx::query(r#"UPDATE "BackupRun" SET "restoredBackupRunId" = $2 WHERE _id = $1"#)
        .bind(no_m_rest_id)
        .bind(no_manifest_src)
        .execute(&pool)
        .await?;
    assert!(run_backups(&store, &bk_env, now).await? >= 1);

    // 8. Corrupt 1 byte of the S3 dump -> drill fails with SHA-256 mismatch (2413-2414).
    let dump_key = objects
        .read()
        .keys()
        .find(|k| k.ends_with("/postgres.dump"))
        .cloned()
        .ok_or("missing s3 dump key")?;
    let original_bytes = objects
        .read()
        .get(&dump_key)
        .cloned()
        .ok_or("missing bytes")?;
    objects
        .write()
        .insert(dump_key.clone(), b"corrupted-dump-bytes".to_vec());
    let bad_drill = store
        .create_backup_run("drill", "manual", None, now)
        .await?;
    let bad_drill_id = Uuid::parse_str(bad_drill["id"].as_str().ok_or("no bad drill id")?)?;
    let _ = run_backups(&store, &bk_env, now).await?;
    let bad_err: Option<String> =
        sqlx::query_scalar(r#"SELECT error FROM "BackupRun" WHERE _id = $1"#)
            .bind(bad_drill_id)
            .fetch_one(&pool)
            .await?;
    assert!(bad_err
        .as_deref()
        .is_some_and(|e| e.contains("SHA-256 checksum mismatch")));
    objects.write().insert(dump_key, original_bytes);

    // 9. POST /backup/find discovers untracked DR manifest and skips tracked/corrupt/phantom ones (4142-4177).
    let (st_find, find_body) = send(&bk, "POST", "/backup/find", &[admin], None).await?;
    assert_eq!(st_find, StatusCode::OK);
    let found_runs = find_body["backups"].as_array().ok_or("backups array")?;
    assert!(found_runs
        .iter()
        .any(|r| r["id"] == json!(dr_id.to_string())
            && r["trigger"] == json!("found-at-destination")));

    // Error branches of discover_offsite_backups + list_prefix Err during backup retention (2361):
    // a) list_prefix returns 500 on bucket "fail-list"
    sqlx::query(r#"UPDATE "BackupSetting" SET config = $2 WHERE _id = $1"#)
        .bind(setting_id)
        .bind(json!({
            "bucket": "fail-list",
            "region": "us-east-1",
            "endpoint": s3_endpoint,
            "accessKeyId": "ak",
            "folder": "backups/",
        }))
        .execute(&pool)
        .await?;
    assert_eq!(
        send(&bk, "POST", "/backup/find", &[admin], None).await?.0,
        StatusCode::OK
    );
    store
        .create_backup_run("backup", "manual", None, now)
        .await?;
    let _ = run_backups(&store, &bk_env, now).await?;
    // b) build_storage_for_setting fails when secrets are unreadable
    sqlx::query(r#"UPDATE "BackupSetting" SET secrets = 'not-json' WHERE _id = $1"#)
        .bind(setting_id)
        .execute(&pool)
        .await?;
    assert_eq!(
        send(&bk, "POST", "/backup/find", &[admin], None).await?.0,
        StatusCode::OK
    );
    // Restore valid S3 setting.
    sqlx::query(r#"UPDATE "BackupSetting" SET config = $2, secrets = $3 WHERE _id = $1"#)
        .bind(setting_id)
        .bind(json!({
            "bucket": "bk",
            "region": "us-east-1",
            "endpoint": s3_endpoint,
            "accessKeyId": "ak",
            "folder": "backups/",
        }))
        .bind(r#"{"secretAccessKey":"sk"}"#)
        .execute(&pool)
        .await?;

    // 10. POST /backup/delete removes off-site S3 prefix (4097-4110), AND local delete without sibling manifest.
    let (st_del, del_body) = send(
        &bk,
        "POST",
        "/backup/delete",
        &[admin],
        Some(json!({ "backupRunId": backup_run_id.to_string() })),
    )
    .await?;
    assert_eq!(st_del, StatusCode::OK);
    assert_eq!(del_body["artifactDeleted"], json!(true));

    let standalone_local = local_storage_dir.path().join("standalone.dump");
    std::fs::write(&standalone_local, b"dump-no-manifest")?;
    let local_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, location, manifest)
           VALUES ($1, 1, 'backup', 'manual', 'succeeded', $2, '{"clickhouse":{"database":"oneuptime"}}'::jsonb)"#,
    )
    .bind(local_run_id)
    .bind(standalone_local.to_string_lossy().as_ref())
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "BackupSetting" SET "destinationType" = 'local' WHERE _id = $1"#)
        .bind(setting_id)
        .execute(&pool)
        .await?;
    // Local restore of a manifest containing a clickhouse section skips off-site ClickHouse restore (2467).
    let local_ch_rest = store
        .create_backup_run("restore", "manual", None, now)
        .await?;
    let local_ch_rest_id = Uuid::parse_str(local_ch_rest["id"].as_str().ok_or("no id")?)?;
    sqlx::query(r#"UPDATE "BackupRun" SET "restoredBackupRunId" = $2 WHERE _id = $1"#)
        .bind(local_ch_rest_id)
        .bind(local_run_id)
        .execute(&pool)
        .await?;
    assert!(run_backups(&store, &bk_env, now).await? >= 1);
    let (st_ldel, ldel_body) = send(
        &bk,
        "POST",
        "/backup/delete",
        &[admin],
        Some(json!({ "backupRunId": local_run_id.to_string() })),
    )
    .await?;
    assert_eq!(st_ldel, StatusCode::OK);
    assert_eq!(ldel_body["artifactDeleted"], json!(true));

    // 11. Stale-run sweeper (2585-2613), scheduled retry with NULL nextBackupAt (2660-2684),
    //     and weekly drill-only scheduling (2696, 2698-2710).
    sqlx::query(
        r#"UPDATE "BackupSetting"
           SET "destinationType" = 's3-compatible', "nextBackupAt" = NULL, "retryBackupAt" = NULL,
               "isDrillEnabled" = false, "nextDrillAt" = NULL
           WHERE _id = $1"#,
    )
    .bind(setting_id)
    .execute(&pool)
    .await?;
    let stale_1 = Uuid::new_v4();
    let stale_2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, "heartbeatAt", "runnerState")
           VALUES
           ($1, 1, 'backup', 'scheduled', 'running', $3, NULL),
           ($2, 1, 'backup', 'scheduled', 'running', $3, '{"isScheduledRetry":true}'::jsonb)"#,
    )
    .bind(stale_1)
    .bind(stale_2)
    .bind(now - ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;
    assert!(run_backups(&store, &bk_env, now).await? >= 2);
    let s1_status: String = sqlx::query_scalar(r#"SELECT status FROM "BackupRun" WHERE _id = $1"#)
        .bind(stale_1)
        .fetch_one(&pool)
        .await?;
    assert_eq!(s1_status, "failed");

    // Settings with no next backup get one first, as Node's scheduler set it; a retry due
    // then runs on the next tick, as a retry.
    sqlx::query(
        r#"UPDATE "BackupSetting"
           SET "retryBackupAt" = $2, "nextBackupAt" = NULL, "isDrillEnabled" = false
           WHERE _id = $1"#,
    )
    .bind(setting_id)
    .bind(now - ChronoDuration::seconds(10))
    .execute(&pool)
    .await?;
    let _ = run_backups(&store, &bk_env, now).await?;
    let next_backup_at: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "nextBackupAt" FROM "BackupSetting" WHERE _id = $1"#)
            .bind(setting_id)
            .fetch_one(&pool)
            .await?;
    assert!(next_backup_at.is_some_and(|at| at > now));
    assert!(run_backups(&store, &bk_env, now).await? >= 1);

    // Due weekly drill ONLY (backup_due = false, retry_due = false -> covers 2696 & 2698-2710).
    sqlx::query(
        r#"UPDATE "BackupSetting"
           SET "nextBackupAt" = $2, "retryBackupAt" = NULL,
               "isDrillEnabled" = true, "nextDrillAt" = $3
           WHERE _id = $1"#,
    )
    .bind(setting_id)
    .bind(now + ChronoDuration::days(1))
    .bind(now - ChronoDuration::seconds(10))
    .execute(&pool)
    .await?;
    assert!(run_backups(&store, &bk_env, now).await? >= 1);

    srv_handle.abort();
    Ok(())
}
