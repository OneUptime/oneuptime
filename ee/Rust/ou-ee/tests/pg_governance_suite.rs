//! Comprehensive PostgreSQL, ClickHouse, Valkey & HTTP tests for `pg_governance`:
//! `PgAuditLogRecorder` (`AuditEmitter` + `AuditLog:EndSessionsThatRanOut`),
//! branding, help & support, team compliance, session-length preview, audit log export,
//! custom notification channels, and live AdminHealth cluster/query console.

#[path = "support/audit_queue.rs"]
mod audit_queue;
#[path = "support/clickhouse.rs"]
mod clickhouse;
#[path = "support/identity.rs"]
mod identity;

use std::sync::Arc;

use audit_queue::store_queued_entries;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode, Uri};
use axum::routing::post;
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::{tenant, Header, Identities};
use ou_auth::session_length::{SessionLengthRule, SessionLengths};
use ou_base_api::{McpDelegationClaims, ProjectAuthState, HEADER_MCP_DELEGATION};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{LocalCacheBackend, ServerCache};
use ou_config::EnvSource;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::session_audit::{
    SessionAuditAction, SessionAuditEvent, SessionOwner, SignInFailureAuditEvent,
    SignInFailureReason,
};
use ou_db_pg::{
    find_table, AuditEmitter, AuditEvent, AuditUpdate, InteractionProps, PgHookRegistry, PgService,
    PgServiceConfig, SignInSettingsClearedAudit, SqlxPgExecutor, UserType,
};
use ou_ee::governance::{
    build_pg_admin_health_router, build_pg_audit_export_router, build_pg_backup_router,
    build_pg_custom_channel_router, build_pg_help_and_support_router,
    build_pg_session_length_router, build_pg_team_compliance_router, build_pg_white_label_router,
    format_pg_active_query, format_pg_blocked_session, format_pg_vacuum_progress,
    map_pg_statements_result, register_governance_model_hooks, BrandingSettings,
    PgAuditLogRecorder, PgAuditRecorderCell, PgGovernanceApiState, PgGovernanceStore,
    ACTIVITY_QUERY_TEXT_LENGTH, AUDIT_LOG_CH_TABLE,
};
use ou_ee::license::{
    compute_ed25519_jwk_thumbprint, issue_license_token, InMemoryLicenseInputsLoader,
    LicenseInputs, LicenseProvider, LicenseTokenClaims, TrustedLicenseKeyRing,
    LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER,
};
use ou_ee::pg_governance::{
    build_redacted_audit_changes, AuditLogExportRunOptions, ShownBranding,
    MAX_CUSTOM_CHANNEL_BODY_LENGTH,
};
use ou_frontend_host::spa::ProductBranding;
use ou_http_kit::{
    encode_cluster_key_header_value, AllowlistEntry, SsrfPolicy, CLUSTER_KEY_HEADER,
};
use ou_notifications::custom_channel::{
    CUSTOM_CHANNEL_EVENT_HEADER, CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE, CUSTOM_CHANNEL_SIGNATURE_HEADER,
};
use ou_notifications::mqtt_broker::Broker;
use ou_security::ClusterKeyAuthorization;
use ou_workers::consumers::audit_log_write::store_audit_log_entries;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use tokio::io::AsyncReadExt;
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
            workflow_run_as_audit: None,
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
                workflow_run_as_audit: None,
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
                        workflow_run_as_audit: None,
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
                        workflow_run_as_audit: None,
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
                    workflow_run_as_audit: None,
                },
                now,
            )
            .await?
    );

    // Verify ClickHouse AuditLogV2 received rows!
    store_queued_entries(&pool, &ch).await?;
    let ch_rows: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT resourceType, action, userEmail FROM {AUDIT_LOG_CH_TABLE} WHERE projectId = '{project_id}'"
        ))
        .await?;
    assert_eq!(ch_rows.len(), 4);

    // An Update a write made for a person round the database's hooks - a merge of exceptions -
    // records only the columns it names, one only OneUptime writes among them
    // (`AuditLogRecorder.recordUpdate` with `includeColumns`).
    let exception_id = Uuid::new_v4().to_string();
    let survivor_id = Uuid::new_v4().to_string();
    let merged_into =
        |id: Value| Map::from_iter([("mergedIntoTelemetryExceptionId".to_string(), id)]);
    let merge = AuditUpdate {
        event: AuditEvent {
            table_name: "TelemetryException".to_string(),
            operation: "update".to_string(),
            record_id: exception_id.clone(),
            tenant_id: Some(project_id.to_string()),
            user_id: Some(user_id.to_string()),
            actor_type: "User".to_string(),
            actor_id: Some(user_id.to_string()),
            api_key_name: None,
            mcp_client_name: None,
            workflow_name: None,
            workflow_run_as_audit: None,
        },
        before: merged_into(Value::Null),
        after: merged_into(json!(survivor_id)),
        include_columns: vec!["mergedIntoTelemetryExceptionId".to_string()],
    };
    assert!(recorder.record_update_event(&merge, now).await?);
    // Through the trait, as the merge routes record it: the unmerge's entry.
    recorder
        .record_update(AuditUpdate {
            before: merged_into(json!(survivor_id)),
            after: merged_into(Value::Null),
            ..merge.clone()
        })
        .await;
    // Nothing changed: no entry.
    let unchanged = AuditUpdate {
        after: merge.before.clone(),
        ..merge.clone()
    };
    assert!(!recorder.record_update_event(&unchanged, now).await?);
    // A column only OneUptime writes is left out unless the write names it.
    let counted = AuditUpdate {
        before: Map::from_iter([("occuranceCount".to_string(), json!(1))]),
        after: Map::from_iter([("occuranceCount".to_string(), json!(2))]),
        include_columns: Vec::new(),
        ..merge.clone()
    };
    assert!(!recorder.record_update_event(&counted, now).await?);
    assert!(
        recorder
            .record_update_event(
                &AuditUpdate {
                    include_columns: vec!["occuranceCount".to_string()],
                    ..counted
                },
                now,
            )
            .await?
    );
    store_queued_entries(&pool, &ch).await?;
    let merge_rows: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT action, userId, changes FROM {AUDIT_LOG_CH_TABLE} WHERE projectId = '{project_id}' AND resourceId = '{exception_id}' ORDER BY createdAt, changes"
        ))
        .await?;
    assert_eq!(merge_rows.len(), 3, "{merge_rows:?}");
    let changes_of = |row: &Value| -> Value {
        serde_json::from_str(row["changes"].as_str().unwrap_or("[]")).unwrap_or(Value::Null)
    };
    let all_changes: Vec<Value> = merge_rows.iter().map(changes_of).collect();
    assert!(merge_rows
        .iter()
        .all(|row| row["action"] == "Update" && row["userId"] == json!(user_id.to_string())));
    for expected in [
        json!([{"field": "mergedIntoTelemetryExceptionId", "oldValue": null, "newValue": survivor_id}]),
        json!([{"field": "mergedIntoTelemetryExceptionId", "oldValue": survivor_id, "newValue": null}]),
        json!([{"field": "occuranceCount", "oldValue": 1, "newValue": 2}]),
    ] {
        assert!(
            all_changes.contains(&expected),
            "{expected} in {all_changes:?}"
        );
    }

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
        workflow_run_as_audit: None,
    };
    assert!(closed_rec.record_event(&err_ev, now).await.is_err());
    closed_rec.emit_audit(err_ev.clone()).await;
    // A create, a delete or an update it cannot record is logged, and the write goes on.
    closed_rec.record_create(err_ev.clone(), Map::new()).await;
    closed_rec.record_delete(err_ev.clone(), Map::new()).await;
    closed_rec
        .record_update(AuditUpdate {
            event: err_ev,
            before: Map::from_iter([("mergedIntoTelemetryExceptionId".to_string(), Value::Null)]),
            after: Map::from_iter([(
                "mergedIntoTelemetryExceptionId".to_string(),
                json!(Uuid::new_v4().to_string()),
            )]),
            include_columns: Vec::new(),
        })
        .await;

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
async fn pg_governance_store_and_its_routers() -> TestResult {
    let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let cache: Arc<dyn ServerCache> = Arc::new(LocalCacheBackend::new(64));
    let store = Arc::new(PgGovernanceStore::new(
        pool.clone(),
        ch.clone(),
        Some(Arc::clone(&cache)),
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
    let admin = ids.confirmed_master_admin(cache.as_ref()).await?;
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
        cluster_key: ClusterKeyAuthorization::in_memory(Some(cluster_secret), "unused"),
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

    // A stored logo that is no image: the one held goes on until the branding is read again
    // (#16862), as an admin's settings page does, and then there is none.
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "brandingLogo" = 'corrupt-not-data-url'
           WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        send(&wl, "GET", "/branding/logo", &[], None).await?.0,
        StatusCode::OK
    );
    store.load_branding().await?;
    assert_eq!(
        send(&wl, "GET", "/branding/logo", &[], None).await?.0,
        StatusCode::NOT_FOUND
    );

    // Stealth 404 when white-label is not entitled!
    let unentitled_wl = build_pg_white_label_router(
        Arc::new(PgGovernanceApiState {
            is_billing_enabled: false,
            license: make_license_provider(true, false)?,
            cluster_key: ClusterKeyAuthorization::in_memory(None, "unused"),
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

    // entries-lost-at requires a valid exportId, respects project/instance scope, returns null
    // for healthy or disabled exports, and returns RFC 3339 UTC retentionDate strictly for
    // unsent rows on failing enabled exports (#16151).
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
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/entries-lost-at",
            &[member_bad, tenant(p_bad)],
            Some(json!({"exportId": export_ok_id.to_string()}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Cross-project or instance export requested on project route -> 422.
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/entries-lost-at",
            &[member1, tenant(p1)],
            Some(json!({"exportId": export_inst_id.to_string()}))
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Healthy project export -> entriesLostAt: null + ISO-8601 readAt (#16539).
    let (ok_lost_st, ok_lost_body) = send(
        &ae,
        "POST",
        "/audit-log-export/entries-lost-at",
        &[member1, tenant(p1)],
        Some(json!({"exportId": export_ok_id.to_string()})),
    )
    .await?;
    assert_eq!(ok_lost_st, StatusCode::OK);
    assert!(ok_lost_body["entriesLostAt"].is_null());
    assert!(ok_lost_body.get("entriesLostReadAt").is_none());
    assert!(ok_lost_body["readAt"]
        .as_str()
        .is_some_and(|s| s.ends_with('Z') && chrono::DateTime::parse_from_rfc3339(s).is_ok()));

    // Failing enabled project export with an already-sent earlier row (shorter retention) and
    // an unsent later row (longer retention): entriesLostAt MUST reflect ONLY the unsent row!
    let sent_time = Utc::now() - ChronoDuration::minutes(20);
    let sent_id = Uuid::new_v4();
    let sent_retention = Utc::now() + ChronoDuration::days(5);
    let sent_line = format!(
        "{}\n",
        json!({
            "_id": sent_id.to_string(),
            "projectId": project_id.to_string(),
            "resourceType": "Monitor",
            "action": "Create",
            "userType": "User",
            "changes": "[]",
            "createdAt": sent_time.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
            "retentionDate": sent_retention.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
        })
    );
    ch.insert_json_each_row_bytes(AUDIT_LOG_CH_TABLE, sent_line.as_bytes())
        .await?;
    // Advance export_fail_id's cursor past sent_time/sent_id so only settled_time (+30d) is unsent.
    sqlx::query(
        r#"UPDATE "AuditLogExport" SET "cursorCreatedAt" = $2, "cursorEntryId" = $3 WHERE _id = $1"#,
    )
    .bind(export_fail_id)
    .bind(sent_time)
    .bind(sent_id)
    .execute(&pool)
    .await?;
    let (fail_lost_st, fail_lost_body) = send(
        &ae,
        "POST",
        "/audit-log-export/entries-lost-at",
        &[member1, tenant(p1)],
        Some(json!({"exportId": export_fail_id.to_string()})),
    )
    .await?;
    assert_eq!(fail_lost_st, StatusCode::OK);
    let lost_str = fail_lost_body["entriesLostAt"]
        .as_str()
        .ok_or("expected ISO-8601 entriesLostAt for failing export")?;
    assert!(
        lost_str.ends_with('Z'),
        "expected UTC RFC3339 Z: {lost_str}"
    );
    let lost_dt = chrono::DateTime::parse_from_rfc3339(lost_str)?.with_timezone(&Utc);
    assert!(
        lost_dt > sent_retention + ChronoDuration::days(10),
        "entriesLostAt must ignore already-sent earlier retention row: got {lost_dt}"
    );
    assert!(fail_lost_body["readAt"]
        .as_str()
        .is_some_and(|s| s.ends_with('Z')));

    // Unreachable ClickHouse on failing export returns 500 (never misleadingly answers null).
    let bad_ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let bad_ch_state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license: state.license.clone(),
        cluster_key: ClusterKeyAuthorization::in_memory(Some(cluster_secret), "unused"),
        store: Arc::new(PgGovernanceStore::new(pool.clone(), bad_ch, None)),
    });
    assert_eq!(
        send(
            &build_pg_audit_export_router(bad_ch_state, ids.auth()),
            "POST",
            "/audit-log-export/entries-lost-at",
            &[member1, tenant(p1)],
            Some(json!({"exportId": export_fail_id.to_string()})),
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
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
    // Instance entries-lost-at rejects missing exportId (400) and project exports (400),
    // and succeeds for a real instance export.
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
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/instance/entries-lost-at",
            &[admin],
            Some(json!({"exportId": export_ok_id.to_string()}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (inst_lost_st, inst_lost_body) = send(
        &ae,
        "POST",
        "/audit-log-export/instance/entries-lost-at",
        &[admin],
        Some(json!({"exportId": export_inst_id.to_string()})),
    )
    .await?;
    assert_eq!(inst_lost_st, StatusCode::OK);
    assert!(inst_lost_body["entriesLostAt"].is_null());
    assert!(inst_lost_body["readAt"]
        .as_str()
        .is_some_and(|s| s.ends_with('Z')));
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
    let member_no_team_read = ids.member(p1, &["ReadProjectIncident"])?;
    let member_read_team = ids.member(p1, &["ReadProjectTeam"])?;
    // Member without TeamComplianceSetting read permission must be refused with 422 and receive
    // no team roster or member email addresses.
    let (st_no_perm, body_no_perm) = send(
        &tc,
        "GET",
        &format!("/team/compliance-status/{team_id}"),
        &[member_no_team_read, tenant(p1)],
        None,
    )
    .await?;
    assert_eq!(st_no_perm, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!body_no_perm.to_string().contains("noncomp@acme.test"));
    assert!(!body_no_perm.to_string().contains("comp@acme.test"));
    // Member with ReadProjectTeam (without ProjectOwner) is permitted.
    assert_eq!(
        send(
            &tc,
            "GET",
            &format!("/team/compliance-status/{team_id}"),
            &[member_read_team, tenant(p1)],
            None
        )
        .await?
        .0,
        StatusCode::OK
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
    // Insert an old UserSession for user_id so the preview counts this user too.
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

    // ---- 6. CustomNotificationChannel Router + SSRF-Pinned Dispatch + Fan-Out Job ----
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

    let cc = build_pg_custom_channel_router(state.clone());
    let ck_val = encode_cluster_key_header_value(cluster_secret)?;
    let ck_hdr: Header = (CLUSTER_KEY_HEADER, Box::leak(ck_val.into_boxed_str()));
    let (without_key, refusal) = send(
        &cc,
        "POST",
        "/notification/custom-channel/send",
        &[],
        Some(json!({"customNotificationChannelId": ch_http.to_string(), "eventType":"Incident"})),
    )
    .await?;
    assert_eq!(without_key, StatusCode::BAD_REQUEST);
    assert_eq!(
        refusal["message"],
        "Cluster key not found. OneUptime's services send it in the \"clusterkey\" request header."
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
    // The job queue's own tables (created via PgJobQueue::ensure_schema, never hand-rolled DDL)
    // populated via the real PgJobQueue::enqueue path and read by /queues & /queues/Worker/failed-jobs.
    let job_queue = ou_jobs::PgJobQueue::new(pool.clone());
    job_queue.ensure_schema().await?;
    let enqueued_id = job_queue
        .enqueue(&ou_jobs::EnqueueJob::new(
            "Worker",
            json!({"jobName": "AdminHealthSeedJob"}),
        ))
        .await?;
    assert!(enqueued_id.is_some());

    let ah = build_pg_admin_health_router(state.clone(), ids.auth());
    assert_eq!(
        send(&ah, "GET", "/overview", &[user], None).await?.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (queues_status, queues_body) = send(&ah, "GET", "/queues", &[admin], None).await?;
    assert_eq!(queues_status, StatusCode::OK);
    let worker_queue = queues_body["queues"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == "Worker"))
        .ok_or("Worker queue missing from /queues")?;
    assert_eq!(worker_queue["waiting"], 1);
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
    // Wait until PostgreSQL tells of the blocked UPDATE. It tells of its other databases too, where
    // a query of another test may wait just then.
    let is_the_update = |row: &&Value| {
        let query = row["blockedQuery"].as_str();
        query.is_some_and(|query| query.contains("_test_pg_activity_lock"))
    };
    let mut observed_activity = json!({});
    let mut blocked_update = None;
    for _ in 0..200 {
        let (act_status, act_body) = send(&ah, "GET", "/postgres-activity", &[admin], None).await?;
        assert_eq!(act_status, StatusCode::OK);
        assert_eq!(act_body["connected"], true);
        let blocked = act_body["blockedSessions"].as_array();
        blocked_update = blocked.and_then(|rows| rows.iter().find(is_the_update).cloned());
        observed_activity = act_body;
        if blocked_update.is_some() {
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
    let blocked_update = blocked_update.ok_or("nothing was told of the blocked UPDATE")?;
    assert!(blocked_update["blockedPid"].is_i64());
    assert!(blocked_update["blockingPid"].is_i64());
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
            cluster_key: ClusterKeyAuthorization::in_memory(Some(cluster_secret), "unused"),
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
        cluster_key: ClusterKeyAuthorization::in_memory(Some(cluster_secret), "unused"),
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
            &build_pg_audit_export_router(unlic_state.clone(), ids.auth()),
            "POST",
            "/audit-log-export/instance/entries-lost-at",
            &[admin],
            Some(json!({"exportId": export_inst_id.to_string()}))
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
        cluster_key: ClusterKeyAuthorization::in_memory(Some(cluster_secret), "unused"),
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

    // Self-hosted Admin Health MUST fail closed (402) when the license snapshot is Missing
    // (no token and no first_seen_at), matching Node's canConfigureFeature (#16102).
    let missing_license = Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs::default())),
        TrustedLicenseKeyRing::empty(),
    ));
    let missing_state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license: missing_license,
        cluster_key: ClusterKeyAuthorization::in_memory(Some(cluster_secret), "unused"),
        store: store.clone(),
    });
    let missing_ah = build_pg_admin_health_router(missing_state, ids.auth());
    assert_eq!(
        send(&missing_ah, "GET", "/overview", &[admin], None)
            .await?
            .0,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        send(&missing_ah, "GET", "/postgres-activity", &[admin], None)
            .await?
            .0,
        StatusCode::PAYMENT_REQUIRED
    );

    // OneUptime Cloud (IS_BILLING_ENABLED=true) has no offline self-hosted Ed25519 license
    // token: governance, backup, and Admin Health gates MUST honor billing mode (#16102).
    let cloud_state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: true,
        license: make_license_provider(false, false)?,
        cluster_key: ClusterKeyAuthorization::in_memory(Some(cluster_secret), "unused"),
        store: store.clone(),
    });
    assert_eq!(
        send(
            &build_pg_admin_health_router(cloud_state.clone(), ids.auth()),
            "GET",
            "/overview",
            &[admin],
            None,
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &build_pg_audit_export_router(cloud_state.clone(), ids.auth()),
            "POST",
            "/audit-log-export/entries-lost-at",
            &[member1, tenant(p1)],
            Some(json!({"exportId": export_ok_id.to_string()})),
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &build_pg_session_length_router(cloud_state.clone(), ids.auth()),
            "POST",
            "/session-length/preview",
            &[admin],
            Some(json!({"sessionLengthInMinutes": 60})),
        )
        .await?
        .0,
        StatusCode::OK
    );
    let (backup_st, backup_body) = send(
        &build_pg_backup_router(cloud_state, ids.auth()),
        "GET",
        "/backup/overview",
        &[admin],
        None,
    )
    .await?;
    assert_eq!(backup_st, StatusCode::OK);
    assert_eq!(backup_body["isActive"], json!(true));
    assert_eq!(backup_body["isAvailable"], json!(true));

    // Empty GlobalConfig fallback in load_branding().
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    assert!(store.load_branding().await?.product_name.is_none());
    Ok(())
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
        cleared_by_user_id: Some(admin),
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

    store_queued_entries(&pool, &ch).await?;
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
    store_queued_entries(&pool, &ch).await?;
    let after: Vec<Value> = ch
        .query_json_rows("SELECT toString(resourceId) AS resourceId FROM AuditLogV2")
        .await?;
    assert_eq!(after.len(), rows.len());

    // Where the server's operator let somebody back in, the entry names nobody for it.
    let by_the_operator = SignInSettingsClearedAudit {
        cleared_by_user_id: None,
        ..cleared(nameless, &removed)
    };
    emitter
        .record_sign_in_settings_cleared(&[by_the_operator])
        .await;
    store_queued_entries(&pool, &ch).await?;
    let by_nobody: Vec<Value> = ch
        .query_json_rows(
            "SELECT resourceName, userType, ifNull(toString(userId), '') AS userId, \
             ifNull(userName, '') AS userName FROM AuditLogV2 WHERE userType != 'User'",
        )
        .await?;
    let expected = json!({ "resourceName": "nameless@acme.test", "userType": "System", "userId": "", "userName": "" });
    assert_eq!(by_nobody, [expected]);

    // A database that cannot be read costs the clear nothing: it is logged.
    pool.close().await;
    emitter.record_sign_in_settings_cleared(&events).await;
    Ok(())
}

/// Failed sign-ins to an existing account (Node's `recordSignInFailures`, #6788): a Sign-In
/// Attempt entry in every project its person is a member of that records audit logs, by the
/// attempt's id, its actor the account - and in no other project.
#[tokio::test]
async fn failed_sign_ins_are_recorded_in_each_of_the_persons_projects() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let mut projects = Vec::new();
    for (name, records) in [("alpha", true), ("beta", true), ("quiet", false)] {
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
        projects.push((project, team));
    }
    let (olive, outsider) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, name, email) in [
        (olive, "Olive Operator", "olive@acme.test"),
        (outsider, "Otto", "otto@acme.test"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" (_id, version, name, email, slug) VALUES ($1, 1, $2, $3, $3)"#,
        )
        .bind(id)
        .bind(name)
        .bind(email)
        .execute(&pool)
        .await?;
    }
    for (project, team) in &projects {
        sqlx::query(
            r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team)
        .bind(olive)
        .execute(&pool)
        .await?;
    }
    let (alpha, beta) = (projects[0].0, projects[1].0);
    let attempt = Uuid::new_v4();
    let first_failed_at = Utc::now() - ChronoDuration::minutes(5);
    let failed = |user_id: Uuid| SignInFailureAuditEvent {
        user_id,
        attempt_id: attempt,
        reason: SignInFailureReason::SingleSignOnRefused,
        sign_in_method: Some("SAML single sign-on".to_string()),
        sso_provider: Some("Okta".to_string()),
        sso_project_id: Some(alpha),
        device: None,
        ip_address: Some("203.0.113.9".to_string()),
        location: None,
        failed_attempts: 3,
        first_failed_at: Some(first_failed_at),
    };

    let license = make_license_provider(true, false)?;
    let recorder = PgAuditLogRecorder::new(pool.clone(), ch.clone(), license, false);
    let emitter: &dyn AuditEmitter = &recorder;
    emitter
        .record_sign_in_failures(vec![failed(olive), failed(outsider)])
        .await;

    store_queued_entries(&pool, &ch).await?;
    let rows: Vec<Value> = ch
        .query_json_rows(
            "SELECT toString(projectId) AS projectId, resourceType, toString(resourceId) AS resourceId, \
             resourceName, rootResourceType, toString(rootResourceId) AS rootResourceId, action, \
             toString(userId) AS userId, userName, userEmail, userType, changes \
             FROM AuditLogV2 ORDER BY projectId",
        )
        .await?;
    let mut expected = vec![alpha.to_string(), beta.to_string()];
    expected.sort();
    let recorded: Vec<String> = rows
        .iter()
        .map(|row| row["projectId"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(recorded, expected);
    for row in &rows {
        assert_eq!(row["resourceType"], "Sign-In Attempt");
        assert_eq!(row["resourceId"], attempt.to_string());
        assert_eq!(row["resourceName"], "Unknown device");
        assert_eq!(row["rootResourceType"], "User");
        assert_eq!(row["rootResourceId"], olive.to_string());
        assert_eq!(row["action"], "SignInFailed");
        assert_eq!(row["userId"], olive.to_string());
        assert_eq!(row["userName"], "Olive Operator");
        assert_eq!(row["userEmail"], "olive@acme.test");
        assert_eq!(row["userType"], "User");
        let changes: Value = match &row["changes"] {
            Value::String(text) => serde_json::from_str(text)?,
            other => other.clone(),
        };
        let fields: Vec<&str> = changes
            .as_array()
            .map(|changes| {
                changes
                    .iter()
                    .filter_map(|change| change["field"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        // The project's own provider is named in its own entry alone.
        let named = row["projectId"] == alpha.to_string();
        let mut want = vec!["reason", "failedAttempts", "signInMethod"];
        if named {
            want.push("ssoProvider");
        }
        want.extend(["ipAddress", "firstFailedAt"]);
        assert_eq!(fields, want);
    }

    // Somebody in no project that records audit logs: no entry.
    assert_eq!(
        recorder
            .record_people_s_sign_in_failures(&[failed(outsider)], Utc::now())
            .await?,
        0
    );
    // A database that cannot be read costs the sign-in nothing: it is logged.
    pool.close().await;
    emitter.record_sign_in_failures(vec![failed(olive)]).await;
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

    // 1. Pure helper edge path: reported column redaction.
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
    //    - excluded op (885), empty update changes (916)
    //    - entries that neither the queue nor ClickHouse takes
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
                    workflow_run_as_audit: None,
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
                    workflow_run_as_audit: None,
                },
                Some(&same_before),
                now,
            )
            .await?
    );

    // An entry stored a minute ago: an export sends it, and one to object storage waits for more.
    let ch_time = |at: DateTime<Utc>| at.format("%Y-%m-%d %H:%M:%S").to_string();
    let entry = json!({
        "_id": Uuid::now_v7(),
        "projectId": pid,
        "resourceType": "Label",
        "resourceId": mon_id,
        "action": "Create",
        "userType": "User",
        "changes": "[]",
        "createdAt": ch_time(now - ChronoDuration::seconds(60)),
        "retentionDate": ch_time(now + ChronoDuration::days(30)),
    });
    ch.insert_json_each_row_bytes(AUDIT_LOG_CH_TABLE, entry.to_string().as_bytes())
        .await?;

    // Entries the queue does not take are stored by the change itself, which says so when
    // ClickHouse does not take them either, and does not wait for one that hangs (#17261).
    let created = AuditEvent {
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
        workflow_run_as_audit: None,
    };
    let recorder_on = |ch: &ClickHouseClient| {
        PgAuditLogRecorder::new(pool.clone(), ch.clone(), license.clone(), false)
    };
    let dead_ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let (_hung, hung_ch) = hung_clickhouse().await?;
    sqlx::query(r#"DROP TABLE "ou_jobs""#)
        .execute(&pool)
        .await?;
    for (ch, problem) in [
        (&dead_ch, "ClickHouse HTTP error"),
        (&hung_ch, "ClickHouse did not answer in time"),
    ] {
        let lost = recorder_on(ch).record_event(&created, now).await;
        assert!(lost.is_err_and(|err| err.contains(problem)), "{problem}");
    }
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    assert!(recorder_on(&dead_ch).record_event(&created, now).await?);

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
    let unreadable_secrets = ou_crypto::encrypt_with_salt(
        r#"{"authHeaderValue":"secret"}"#,
        "another-encryption-secret",
        b"gov-sec1",
    );
    sqlx::query(
        r#"INSERT INTO "AuditLogExport"
           (_id, version, "projectId", name, "destinationType", config, secrets, "isEnabled",
            "schemaVersion", "cursorCreatedAt", "cursorEntryId", "startsAt")
           VALUES
           ($1, 1, NULL, 'BadSec', 'webhook', $5, $11, true, 3, NULL, NULL, NULL),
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
    .bind(&unreadable_secrets)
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
        cluster_key: ClusterKeyAuthorization::in_memory(None, "unused"),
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
    // Stored secrets that cannot be decrypted are said.
    let (st_bad, bad_body) = send(
        &ae,
        "POST",
        "/audit-log-export/instance/test",
        &[admin],
        Some(json!({ "exportId": exp_bad_sec.to_string() })),
    )
    .await?;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);
    assert!(
        bad_body
            .to_string()
            .contains("Failed to decrypt stored secrets"),
        "{bad_body}"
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
    // Inline destinationType with schemaVersion override + unreachable target -> HTTP 200 isSuccessful=false (#16539).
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
    assert_eq!(st_fail, StatusCode::OK);
    assert_eq!(fail_body["ok"], json!(false));
    assert_eq!(fail_body["isSuccessful"], json!(false));
    // Invalid destination settings still return 400 Bad Request.
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/instance/test",
            &[admin],
            Some(json!({
                "destinationType": "webhook",
                "config": {},
            })),
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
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

/// **Send a test entry** says of a syslog receiver whether it took the entry, and else what to
/// check. The entry names the installation it comes from and has the version the export sends.
#[tokio::test]
async fn a_test_entry_says_whether_a_syslog_receiver_took_it() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let store = Arc::new(PgGovernanceStore::new(pool.clone(), ch, None));
    store.set_webhook_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });
    store.set_backup_env(EnvSource::from_pairs([("HOST", "oneuptime.example.com")]));
    let ids = Identities::new();
    let admin = ids.master_admin()?;
    let state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license: make_license_provider(true, true)?,
        cluster_key: ClusterKeyAuthorization::in_memory(None, "unused"),
        store,
    });
    let router = build_pg_audit_export_router(state, ids.auth());
    let test = |body: Value| {
        let router = router.clone();
        async move {
            let at = "/audit-log-export/instance/test";
            let (status, told) = send(&router, "POST", at, &[admin], Some(body)).await?;
            assert_eq!(status, StatusCode::OK, "{told}");
            assert_eq!(told["ok"], told["isSuccessful"]);
            let message = told["message"].as_str().unwrap_or_default().to_string();
            Ok::<_, Box<dyn std::error::Error>>((told["isSuccessful"] == json!(true), message))
        }
    };
    let receiver = |protocol: &str, port: u16| json!({ "host": "127.0.0.1", "port": port, "protocol": protocol });

    // One that resets the connection, at once or after the first bytes, and two that are not there.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let resetting = tokio::spawn(async move {
        for bytes in [0, 10] {
            let (mut socket, _) = listener.accept().await?;
            socket.read_exact(&mut vec![0; bytes]).await?;
            socket.set_zero_linger()?;
        }
        std::io::Result::Ok(())
    });
    let closed = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
    let closed_port = closed.local_addr()?.port();
    drop(closed);
    let reset = format!("The connection to the syslog receiver at 127.0.0.1:{port} failed (E");
    for (config, words) in [
        (receiver("tcp", port), reset.clone()),
        (receiver("tcp", port), reset),
        (
            receiver("tcp", closed_port),
            format!("Nothing accepted the connection at 127.0.0.1:{closed_port} (ECONNREFUSED). Check the host, the port and the protocol."),
        ),
        (
            receiver("udp", closed_port),
            format!("Nothing receives syslog over UDP at 127.0.0.1:{closed_port}: its host answered that the port is closed (ECONNREFUSED). Check the host, the port and the protocol."),
        ),
    ] {
        let (is_sent, message) = test(json!({ "destinationType": "syslog", "config": config })).await?;
        assert!(!is_sent && message.starts_with(&words), "{message}");
    }
    resetting.await??;

    // One that takes it, in each version that can be asked for; a saved export sends its own.
    let saved = Uuid::new_v4();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    sqlx::query(
        r#"INSERT INTO "AuditLogExport" (_id, version, name, "destinationType", config, secrets, "isEnabled", "schemaVersion")
           VALUES ($1, 1, 'SIEM', 'syslog', $2, '{}', true, 2)"#,
    )
    .bind(saved)
    .bind(receiver("tcp", port))
    .execute(&pool)
    .await?;
    let (unsaved, saved) = (
        json!({ "destinationType": "syslog", "config": receiver("tcp", port) }),
        json!({ "exportId": saved }),
    );
    let versions = [
        (&unsaved, Value::Null, 3),
        (&unsaved, json!(1), 1),
        (&unsaved, json!("2"), 2),
        (&saved, Value::Null, 2),
        (&saved, json!(3), 3),
    ];
    let count = versions.len();
    let taking = tokio::spawn(async move {
        let mut got = Vec::new();
        for _ in 0..count {
            let (mut socket, _) = listener.accept().await?;
            let mut message = String::new();
            socket.read_to_string(&mut message).await?;
            got.push(message);
        }
        std::io::Result::Ok(got)
    });
    let sent = format!("A test entry was sent to syslog://127.0.0.1:{port}. Its action is Test.");
    for (body, version, _) in &versions {
        let mut body = (*body).clone();
        body["schemaVersion"] = version.clone();
        assert_eq!(test(body).await?, (true, sent.clone()));
    }
    for (message, (_, asked, version)) in taking.await??.iter().zip(&versions) {
        let entry = format!(" oneuptime.example.com oneuptime - audit-log - {{\"schemaVersion\":{version},\"id\":\"");
        assert!(message.contains(&entry), "{asked}: {message}");
        assert!(message.contains(r#""action":"Test","resourceType":"Audit Log Export""#));
    }

    // There is no other version, as whoever saves one is told.
    for version in [json!("newest"), json!(9), json!([])] {
        let mut body = unsaved.clone();
        body["schemaVersion"] = version;
        let at = "/audit-log-export/instance/test";
        let (status, told) = send(&router, "POST", at, &[admin], Some(body)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{told}");
        assert_eq!(told["error"], "Record Version must be 1, 2 or 3.");
    }
    Ok(())
}

/// "Test connection" in the form of a saved export sends with what a save of it would store
/// (#17531): what was emptied is gone, and a credential that is left empty is the stored one.
#[tokio::test]
async fn a_saved_export_is_tested_with_what_its_form_would_store() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    // Whatever is sent to the destinations: the path and the headers.
    type Asked = Arc<Mutex<Vec<(String, HeaderMap)>>>;
    let asked: Asked = Arc::default();
    let seen = Arc::clone(&asked);
    let destinations = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
        let seen = Arc::clone(&seen);
        async move {
            seen.lock().push((uri.path().to_string(), headers));
            StatusCode::OK
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, destinations).await;
    });

    let (webhook, storage) = (Uuid::new_v4(), Uuid::new_v4());
    let url = format!("http://{address}/audit");
    let endpoint = format!("http://{address}");
    // Stored without a Region, which the form fills in.
    let bucket = json!({
        "endpoint": endpoint, "bucket": "audit-logs", "accessKeyId": "minio-admin",
        "folder": "oneuptime/logs",
    });
    sqlx::query(
        r#"INSERT INTO "AuditLogExport"
           (_id, version, name, "destinationType", config, secrets, "isEnabled", "schemaVersion")
           VALUES
           ($1, 1, 'SIEM', 'webhook', $2, $3, true, 3),
           ($4, 1, 'Storage', 's3-compatible', $5, '{"secretAccessKey":"a made-up secret"}', true, 3)"#,
    )
    .bind(webhook)
    .bind(json!({ "url": url, "bodyFormat": "ndjson", "headerName": "X-Api-Key" }))
    .bind(json!({ "headerValue": "a made-up value", "signingSecret": "a made-up secret" }).to_string())
    .bind(storage)
    .bind(&bucket)
    .execute(&pool)
    .await?;
    let store = Arc::new(PgGovernanceStore::new(pool.clone(), ch, None));
    store.set_webhook_ssrf_policy(SsrfPolicy {
        allowlist: [AllowlistEntry::parse(&address.ip().to_string())]
            .into_iter()
            .flatten()
            .collect(),
        ..SsrfPolicy::default()
    });
    let ids = Identities::new();
    let admin = ids.master_admin()?;
    let state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license: make_license_provider(true, false)?,
        cluster_key: ClusterKeyAuthorization::in_memory(None, "unused"),
        store,
    });
    let api = build_pg_audit_export_router(state, ids.auth());
    let test = |body: Value| {
        let (api, asked) = (&api, &asked);
        async move {
            let route = "/audit-log-export/instance/test";
            let (status, answer) = send(api, "POST", route, &[admin], Some(body)).await?;
            let sent = asked.lock().pop();
            Ok::<_, Box<dyn std::error::Error>>((status, answer, sent))
        }
    };
    let header = |headers: &HeaderMap, name: &str| {
        let value = headers.get(name).and_then(|value| value.to_str().ok());
        value.unwrap_or_default().to_string()
    };

    // As it is stored.
    let (_, answer, sent) = test(json!({ "exportId": webhook })).await?;
    assert_eq!(answer["isSuccessful"], true, "{answer}");
    let (_, headers) = sent.ok_or("nothing was sent")?;
    assert_eq!(header(&headers, "x-api-key"), "a made-up value");
    assert_eq!(header(&headers, "content-type"), "application/x-ndjson");

    // Its header and its body format are emptied in the form; the credential is left as it is.
    let emptied = json!({ "exportId": webhook, "config": { "url": url }, "secrets": {} });
    let (_, answer, sent) = test(emptied).await?;
    assert_eq!(answer["isSuccessful"], true, "{answer}");
    let (_, headers) = sent.ok_or("nothing was sent")?;
    assert_eq!(header(&headers, "x-api-key"), "");
    assert_eq!(header(&headers, "authorization"), "a made-up value");
    assert_eq!(header(&headers, "content-type"), "application/json");
    assert_ne!(header(&headers, "x-oneuptime-signature"), "");

    // Its folder is emptied, and the Region is the one the form shows.
    let mut config = bucket.clone();
    config["region"] = json!("us-east-1");
    if let Some(config) = config.as_object_mut() {
        config.remove("folder");
    }
    for (config, folder) in [(bucket, "oneuptime/logs"), (config, "oneuptime/audit-logs")] {
        let (_, answer, sent) = test(json!({ "exportId": storage, "config": config })).await?;
        assert_eq!(answer["isSuccessful"], true, "{answer}");
        let (path, _) = sent.ok_or("nothing was sent")?;
        let file = format!("/audit-logs/{folder}/oneuptime-audit-log-export-test.ndjson.gz");
        assert_eq!(path, file);
    }

    // What a save refuses is refused in the same words, before anything is sent.
    for (body, refusal) in [
        (
            json!({ "exportId": webhook, "config": { "url": url, "colour": "blue" } }),
            "Configuration contains an unknown setting \"colour\" for Webhook.",
        ),
        (
            json!({ "exportId": webhook, "config": { "headerName": "X-Api-Key" } }),
            "URL is required for Webhook.",
        ),
        (
            json!({ "destinationType": "syslog", "config": { "host": "syslog", "port": 70000 } }),
            "Port must be a whole number from 1 to 65535.",
        ),
        (
            json!({ "config": { "url": url } }),
            "Destination must be one of: Amazon S3, S3-compatible storage, Google Cloud Storage, Azure Blob Storage, Webhook or Syslog.",
        ),
        (
            json!({ "exportId": webhook, "schemaVersion": 9 }),
            "Record Version must be 1, 2 or 3.",
        ),
    ] {
        let (status, answer, sent) = test(body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}: {answer}");
        assert_eq!(answer["error"], refusal);
        assert!(sent.is_none(), "{refusal}: {sent:?}");
    }
    server.abort();
    Ok(())
}

/// AuditLogExport routes enforce `ProjectOwner`/`ProjectAdmin` permissions, block read-only
/// credentials on `/test`, enforce Cloud Enterprise plan & paid subscription gates, drop
/// stored decrypted secrets whenever `/test` changes destination target fields (preventing
/// secret exfiltration), and match Node's `readAt` + HTTP 200 delivery-failure wire contract
/// (#16527, #16539).
#[tokio::test]
async fn audit_log_export_enforces_rbac_plan_secret_isolation_and_wire_contract() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };

    type CapturedHeaders = Arc<Mutex<Vec<(Option<String>, Option<String>)>>>;
    let orig_headers: CapturedHeaders = Arc::new(Mutex::new(Vec::new()));
    let evil_headers: CapturedHeaders = Arc::new(Mutex::new(Vec::new()));
    let orig_capture = Arc::clone(&orig_headers);
    let evil_capture = Arc::clone(&evil_headers);

    let capture_app = Router::new()
        .route(
            "/orig",
            post(move |headers: HeaderMap| {
                let cap = Arc::clone(&orig_capture);
                async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    let sig = headers
                        .get("x-oneuptime-signature")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    cap.lock().push((auth, sig));
                    StatusCode::OK
                }
            }),
        )
        .route(
            "/evil",
            post(move |headers: HeaderMap| {
                let cap = Arc::clone(&evil_capture);
                async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    let sig = headers
                        .get("x-oneuptime-signature")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    cap.lock().push((auth, sig));
                    StatusCode::OK
                }
            }),
        )
        .route(
            "/fail",
            post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, capture_app).await;
    });

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName")
           VALUES ($1, 1, 'Cloud Free', 'cloud-free-16527', 'Free')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let enc_secret = "audit-export-enc-secret-16527";
    let stored_secrets = ou_crypto::encrypt(
        &json!({
            "headerValue": "Bearer top-secret-siem-token",
            "signingSecret": "webhook-hmac-secret-16527",
        })
        .to_string(),
        enc_secret,
    );
    let export_id = Uuid::new_v4();
    let syslog_export_id = Uuid::new_v4();
    let orig_url = format!("http://{addr}/orig");
    let evil_url = format!("http://{addr}/evil");
    let fail_url = format!("http://{addr}/fail");
    sqlx::query(
        r#"INSERT INTO "AuditLogExport"
           (_id, version, "projectId", name, "destinationType", config, secrets, "isEnabled", "schemaVersion")
           VALUES
           ($1, 1, $2, 'Saved Webhook', 'webhook', $3, $4, true, 3),
           ($5, 1, $2, 'Saved Syslog', 'syslog', $6, '{}', true, 3)"#,
    )
    .bind(export_id)
    .bind(project_id)
    .bind(json!({ "url": orig_url, "headerName": "Authorization" }))
    .bind(&stored_secrets)
    .bind(syslog_export_id)
    .bind(json!({ "host": "127.0.0.1", "port": 6514, "protocol": "tcp" }))
    .execute(&pool)
    .await?;

    let store = Arc::new(PgGovernanceStore::new(pool.clone(), ch, None));
    store.set_backup_env(EnvSource::from_pairs([("ENCRYPTION_SECRET", enc_secret)]));
    store.set_webhook_ssrf_policy(SsrfPolicy {
        allowlist: [AllowlistEntry::parse(&addr.ip().to_string())]
            .into_iter()
            .flatten()
            .collect(),
        ..SsrfPolicy::default()
    });

    let ids = Identities::new();
    let pid_str = ids.known_project(&project_id.to_string());
    let plain_member = ids.member(pid_str, &["ProjectMember", "ReadMonitor"])?;
    let owner = ids.member(pid_str, &["ProjectOwner"])?;
    let admin_user_id = Uuid::new_v4().to_string();
    ids.grant(&admin_user_id, pid_str, &["ProjectOwner"])?;
    let master_admin_member = ids.session_of(&admin_user_id, true)?;

    // Read-only MCP delegation credential with ProjectOwner role in the project.
    let ro_user_id = Uuid::new_v4().to_string();
    ids.grant(&ro_user_id, pid_str, &["ProjectOwner"])?;
    ids.resolver().add_mcp_token(
        "ro-audit-export-token",
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "mcp-ro".to_string(),
            client_name: "MCP RO".to_string(),
            user_id: ro_user_id,
            project_id: pid_str.to_string(),
            can_write: false,
        },
    );
    let ro_mcp: Header = (HEADER_MCP_DELEGATION, "ro-audit-export-token");

    let cloud_state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: true,
        license: make_license_provider(false, false)?,
        cluster_key: ClusterKeyAuthorization::in_memory(None, "unused"),
        store: store.clone(),
    });
    let ae = build_pg_audit_export_router(cloud_state.clone(), ids.auth());

    // 1. Non-admin project member is refused on BOTH /test and /entries-lost-at (422).
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/test",
            &[plain_member, tenant(pid_str)],
            Some(json!({ "exportId": export_id.to_string() })),
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/entries-lost-at",
            &[plain_member, tenant(pid_str)],
            Some(json!({ "exportId": export_id.to_string() })),
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    // 2. Read-only MCP credential is refused on /test (422) but allowed on /entries-lost-at (200).
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/test",
            &[ro_mcp, tenant(pid_str)],
            Some(json!({ "exportId": export_id.to_string() })),
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (ro_lost_st, ro_lost_body) = send(
        &ae,
        "POST",
        "/audit-log-export/entries-lost-at",
        &[ro_mcp, tenant(pid_str)],
        Some(json!({ "exportId": export_id.to_string() })),
    )
    .await?;
    assert_eq!(ro_lost_st, StatusCode::OK);
    assert!(ro_lost_body["readAt"].is_string());

    // 3. Cloud Free plan blocks /test with 402 PaymentRequired, while /entries-lost-at remains readable.
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/test",
            &[owner, tenant(pid_str)],
            Some(json!({ "exportId": export_id.to_string() })),
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/entries-lost-at",
            &[owner, tenant(pid_str)],
            Some(json!({ "exportId": export_id.to_string() })),
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Master admin bypasses project plan/role checks on /test.
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/test",
            &[master_admin_member, tenant(pid_str)],
            Some(json!({ "exportId": export_id.to_string() })),
        )
        .await?
        .0,
        StatusCode::OK
    );
    orig_headers.lock().clear();

    // 4. Unpaid subscription blocks /test and /entries-lost-at with 402 PaymentRequired.
    ids.resolver().add_project(ProjectAuthState {
        project_id: pid_str.to_string(),
        is_blocked: false,
        current_plan: Some(ou_db_pg::PlanType::Enterprise),
        is_subscription_unpaid: true,
        requires_sso: false,
    });
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/test",
            &[owner, tenant(pid_str)],
            Some(json!({ "exportId": export_id.to_string() })),
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        send(
            &ae,
            "POST",
            "/audit-log-export/entries-lost-at",
            &[owner, tenant(pid_str)],
            Some(json!({ "exportId": export_id.to_string() })),
        )
        .await?
        .0,
        StatusCode::PAYMENT_REQUIRED
    );

    // 5. Upgrade project to paid Enterprise plan -> /test is allowed.
    ids.resolver().add_project(ProjectAuthState {
        project_id: pid_str.to_string(),
        is_blocked: false,
        current_plan: Some(ou_db_pg::PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    sqlx::query(r#"UPDATE "Project" SET "planName" = 'Enterprise' WHERE _id = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    // 6. Secret exfiltration prevention: overriding `config.url` drops stored secrets!
    let (evil_st, evil_body) = send(
        &ae,
        "POST",
        "/audit-log-export/test",
        &[owner, tenant(pid_str)],
        Some(json!({
            "exportId": export_id.to_string(),
            "config": { "url": evil_url },
        })),
    )
    .await?;
    assert_eq!(evil_st, StatusCode::OK);
    assert_eq!(evil_body["isSuccessful"], json!(true));
    let seen_evil = evil_headers.lock().clone();
    assert_eq!(seen_evil.len(), 1);
    assert!(
        seen_evil[0].0.is_none() && seen_evil[0].1.is_none(),
        "overriding config.url must NEVER transmit stored Authorization or signingSecret: {seen_evil:?}"
    );

    // Testing the unchanged target URL keeps using stored secrets cleanly.
    let (same_st, same_body) = send(
        &ae,
        "POST",
        "/audit-log-export/test",
        &[owner, tenant(pid_str)],
        Some(json!({
            "exportId": export_id.to_string(),
            "config": { "url": orig_url },
        })),
    )
    .await?;
    assert_eq!(same_st, StatusCode::OK);
    assert_eq!(same_body["isSuccessful"], json!(true));
    let seen_orig = orig_headers.lock().clone();
    assert_eq!(seen_orig.len(), 1);
    assert_eq!(
        seen_orig[0].0.as_deref(),
        Some("Bearer top-secret-siem-token")
    );
    assert!(seen_orig[0]
        .1
        .as_deref()
        .is_some_and(|s| s.starts_with("sha256=")));

    // Non-string numeric target override (`port`) also triggers target-change comparison cleanly.
    let (syslog_st, syslog_body) = send(
        &ae,
        "POST",
        "/audit-log-export/test",
        &[owner, tenant(pid_str)],
        Some(json!({
            "exportId": syslog_export_id.to_string(),
            "config": { "host": "127.0.0.1", "port": 1, "protocol": "tcp" },
        })),
    )
    .await?;
    assert_eq!(syslog_st, StatusCode::OK);
    assert_eq!(syslog_body["isSuccessful"], json!(false));

    // 7. Destination delivery failure (HTTP 500 from webhook) returns HTTP 200 with isSuccessful: false.
    let (fail_st, fail_body) = send(
        &ae,
        "POST",
        "/audit-log-export/test",
        &[owner, tenant(pid_str)],
        Some(json!({
            "destinationType": "webhook",
            "config": { "url": fail_url },
        })),
    )
    .await?;
    assert_eq!(fail_st, StatusCode::OK);
    assert_eq!(fail_body["isSuccessful"], json!(false));
    assert!(fail_body["message"]
        .as_str()
        .is_some_and(|m| m.contains("500")));

    srv.abort();
    Ok(())
}

async fn seed_timeline_row(pool: &PgPool, status: &str) -> Result<Uuid, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    let id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "UserOnCallLogTimeline"
             (version, "projectId", "userId", "userNotificationLogId",
              "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
              "userNotificationEventType", status, "statusMessage", "createdAt", "updatedAt")
           VALUES (1, uuid_generate_v4(), uuid_generate_v4(), uuid_generate_v4(),
                   uuid_generate_v4(), uuid_generate_v4(),
                   'Incident Created', $1, 'Sending', now(), now())
           RETURNING _id"#,
    )
    .bind(status)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    Ok(id)
}

#[tokio::test]
async fn a4_t5_12_custom_channel_send_delegates_hmac_mqtt_health_license_and_timeline() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_guard, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };

    // Mock HTTP receiver capturing headers and exact raw body (verifying HMAC + unwrapped payload).
    type CapturedHttpReq = (Option<String>, Option<String>, String);
    let captured: Arc<Mutex<Vec<CapturedHttpReq>>> = Arc::new(Mutex::new(Vec::new()));
    let cap_ok = Arc::clone(&captured);
    let mock_http = Router::new()
        .route(
            "/ok",
            post(move |headers: HeaderMap, body: String| {
                let cap = Arc::clone(&cap_ok);
                async move {
                    let ev = headers
                        .get(CUSTOM_CHANNEL_EVENT_HEADER)
                        .and_then(|v| v.to_str().ok())
                        .map(ToString::to_string);
                    let sig = headers
                        .get(CUSTOM_CHANNEL_SIGNATURE_HEADER)
                        .and_then(|v| v.to_str().ok())
                        .map(ToString::to_string);
                    cap.lock().push((ev, sig, body));
                    StatusCode::OK
                }
            }),
        )
        .route(
            "/fail",
            post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        );
    let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let http_addr = http_listener.local_addr()?;
    let http_srv = tokio::spawn(async move {
        let _ = axum::serve(http_listener, mock_http).await;
    });

    let mqtt_broker = Broker::letting_in("pager", "mqtt-pass").await?;

    let enc_secret = "a4-t5-12-enc-secret";
    let store = Arc::new(PgGovernanceStore::new(pool.clone(), ch, None));
    store.set_backup_env(EnvSource::from_pairs([("ENCRYPTION_SECRET", enc_secret)]));
    store.set_webhook_ssrf_policy(SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });

    let ch_http_ok = Uuid::new_v4();
    let ch_http_fail = Uuid::new_v4();
    let ch_disabled = Uuid::new_v4();
    let ch_mqtt_ok = Uuid::new_v4();
    let ch_mqtt_missing_broker = Uuid::new_v4();
    let signing_secret = "hmac-super-secret-value";

    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel"
           (_id, version, name, transport, "webhookUrl", secret, "isEnabled", "pageEveryoneByDefault",
            "mqttBrokerUrl", "mqttTopicTemplate", "mqttQos", "mqttRetain", "mqttClientIdPrefix",
            "mqttUsername", "mqttPassword")
           VALUES
             ($1, 1, 'SignedPager', 'http', $2, $3, true, false, NULL, NULL, NULL, false, NULL, NULL, NULL),
             ($4, 1, 'FailingPager', 'http', $5, $3, true, false, NULL, NULL, NULL, false, NULL, NULL, NULL),
             ($6, 1, 'DisabledPager', 'http', $2, $3, false, false, NULL, NULL, NULL, false, NULL, NULL, NULL),
             ($7, 1, 'FactoryMqtt', 'mqtt', NULL, $3, true, false, $8, NULL, 1, false, NULL, 'pager', $9),
             ($10, 1, 'BrokenMqtt', 'mqtt', NULL, $3, true, false, NULL, NULL, NULL, false, NULL, NULL, NULL)"#,
    )
    .bind(ch_http_ok)
    .bind(ou_crypto::encrypt(&format!("http://{http_addr}/ok"), enc_secret))
    .bind(ou_crypto::encrypt(signing_secret, enc_secret))
    .bind(ch_http_fail)
    .bind(format!("http://{http_addr}/fail"))
    .bind(ch_disabled)
    .bind(ch_mqtt_ok)
    .bind(ou_crypto::encrypt(
        &format!("mqtt://{}", mqtt_broker.address),
        enc_secret,
    ))
    .bind(ou_crypto::encrypt("mqtt-pass", enc_secret))
    .bind(ch_mqtt_missing_broker)
    .execute(&pool)
    .await?;

    let cluster_secret = "cluster-a4-t5-12";
    let ck_val = encode_cluster_key_header_value(cluster_secret)?;
    let ck_hdr: Header = (CLUSTER_KEY_HEADER, Box::leak(ck_val.into_boxed_str()));
    let _ids = Identities::new();

    // 1. Unlicensed (CustomNotificationChannels inactive) refuses send AND marks timeline Error.
    let unlicensed_cc = build_pg_custom_channel_router(Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license: make_license_provider(false, false)?,
        cluster_key: ClusterKeyAuthorization::in_memory(Some(cluster_secret), "unused"),
        store: store.clone(),
    }));
    let tl_unlicensed = seed_timeline_row(&pool, "Sending").await?;
    let (st, unlic_body) = send(
        &unlicensed_cc,
        "POST",
        "/notification/custom-channel/send",
        &[ck_hdr],
        Some(json!({
            "customNotificationChannelId": ch_http_ok.to_string(),
            "eventType": "Incident",
            "payload": { "id": 1 },
            "userOnCallLogTimelineId": tl_unlicensed.to_string(),
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(unlic_body["ok"], json!(false));
    assert_eq!(
        unlic_body["message"],
        json!(CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE)
    );
    let (tl_status, tl_msg): (String, String) = sqlx::query_as(
        r#"SELECT status, "statusMessage" FROM "UserOnCallLogTimeline" WHERE _id = $1"#,
    )
    .bind(tl_unlicensed)
    .fetch_one(&pool)
    .await?;
    assert_eq!(tl_status, "Error");
    assert_eq!(tl_msg, CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE);
    assert!(captured.lock().is_empty());

    // Licensed router for the remaining checks.
    let cc = build_pg_custom_channel_router(Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license: make_license_provider(true, false)?,
        cluster_key: ClusterKeyAuthorization::in_memory(Some(cluster_secret), "unused"),
        store: store.clone(),
    }));

    // 2. HTTP send: decrypted webhookUrl & secret, raw unwrapped payload, valid HMAC-SHA256 signature,
    //    Node-schema deliveryHealth (`lastSucceededAt` / `lastWorkedAt`), and timeline -> `Sent`!
    let tl_ok = seed_timeline_row(&pool, "Sending").await?;
    let (st, ok_body) = send(
        &cc,
        "POST",
        "/notification/custom-channel/send",
        &[ck_hdr],
        Some(json!({
            "customNotificationChannelId": ch_http_ok.to_string(),
            "eventType": "Incident",
            "payload": { "incidentId": "inc-42" },
            "userOnCallLogTimelineId": tl_ok.to_string(),
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ok_body["ok"], json!(true));
    assert_eq!(ok_body["statusCode"], json!(200));
    {
        let reqs = captured.lock();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].0.as_deref(), Some("Incident"));
        let raw_body = &reqs[0].2;
        assert_eq!(
            serde_json::from_str::<Value>(raw_body)?,
            json!({ "incidentId": "inc-42" }),
            "HTTP body must be raw payload, not wrapped in channelId/eventType/payload"
        );
        let key =
            aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, signing_secret.as_bytes());
        let expected_sig = format!(
            "sha256={}",
            hex::encode(aws_lc_rs::hmac::sign(&key, raw_body.as_bytes()).as_ref())
        );
        assert_eq!(reqs[0].1.as_deref(), Some(expected_sig.as_str()));
    }
    let health_ok: Value = sqlx::query_scalar(
        r#"SELECT "deliveryHealth" FROM "CustomNotificationChannel" WHERE _id = $1"#,
    )
    .bind(ch_http_ok)
    .fetch_one(&pool)
    .await?;
    assert!(health_ok["lastSucceededAt"].is_string(), "{health_ok}");
    assert!(health_ok["lastWorkedAt"].is_string(), "{health_ok}");
    assert!(health_ok.get("lastAttemptAt").is_none());
    let tl_ok_status: String =
        sqlx::query_scalar(r#"SELECT status FROM "UserOnCallLogTimeline" WHERE _id = $1"#)
            .bind(tl_ok)
            .fetch_one(&pool)
            .await?;
    assert_eq!(tl_ok_status, "Sent");

    // 3. Disabled channel: refused when isTest=false, allowed when isTest=true!
    let (st, dis_body) = send(
        &cc,
        "POST",
        "/notification/custom-channel/send",
        &[ck_hdr],
        Some(json!({
            "customNotificationChannelId": ch_disabled.to_string(),
            "eventType": "Incident",
            "payload": { "x": 1 },
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dis_body["ok"], json!(false));
    assert!(dis_body["message"]
        .as_str()
        .is_some_and(|m| m.contains("is turned off")));

    let (st, test_body) = send(
        &cc,
        "POST",
        "/notification/custom-channel/send",
        &[ck_hdr],
        Some(json!({
            "customNotificationChannelId": ch_disabled.to_string(),
            "eventType": "Test",
            "payload": { "test": true },
            "isTest": true,
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(test_body["ok"], json!(true));

    // 4. Oversized payload (> MAX_CUSTOM_CHANNEL_BODY_LENGTH) is refused without sending.
    let (st, big_body) = send(
        &cc,
        "POST",
        "/notification/custom-channel/send",
        &[ck_hdr],
        Some(json!({
            "customNotificationChannelId": ch_http_ok.to_string(),
            "eventType": "Incident",
            "payload": { "blob": "a".repeat(MAX_CUSTOM_CHANNEL_BODY_LENGTH + 1) },
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(big_body["ok"], json!(false));
    assert!(big_body["message"]
        .as_str()
        .is_some_and(|m| m.contains("longer than")));

    // 5. MQTT channel with missing broker URL returns ok=false (NEVER fakes 200 OK!).
    let (st, missing_mqtt) = send(
        &cc,
        "POST",
        "/notification/custom-channel/send",
        &[ck_hdr],
        Some(json!({
            "customNotificationChannelId": ch_mqtt_missing_broker.to_string(),
            "eventType": "Incident",
            "payload": { "user": { "email": "ops@example.com" } },
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(missing_mqtt["ok"], json!(false));
    assert!(missing_mqtt["statusCode"].is_null());

    // 6. Real MQTT channel publishes QoS 1 message to broker and records deliveryHealth!
    let (st, mqtt_res) = send(
        &cc,
        "POST",
        "/notification/custom-channel/send",
        &[ck_hdr],
        Some(json!({
            "customNotificationChannelId": ch_mqtt_ok.to_string(),
            "eventType": "Incident",
            "payload": {
                "event": "on-call.page",
                "user": { "email": "oncall@example.com" }
            },
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mqtt_res["ok"], json!(true), "{mqtt_res}");
    let published = mqtt_broker.published(1).await;
    let [page] = published.as_slice() else {
        return Err(format!("one page was to come: {published:?}").into());
    };
    assert_eq!(page.topic, "oneuptime/pages/oncall@example.com");
    assert_eq!(
        serde_json::from_slice::<Value>(&page.body)?["event"],
        json!("on-call.page")
    );
    assert_eq!(
        page.user_property(CUSTOM_CHANNEL_EVENT_HEADER),
        Some("Incident")
    );
    assert!(page.is_signed_with(signing_secret), "{page:?}");
    let mqtt_health: Value = sqlx::query_scalar(
        r#"SELECT "deliveryHealth" FROM "CustomNotificationChannel" WHERE _id = $1"#,
    )
    .bind(ch_mqtt_ok)
    .fetch_one(&pool)
    .await?;
    assert!(mqtt_health["lastSucceededAt"].is_string(), "{mqtt_health}");

    // 7. Failing HTTP channel records Node-schema failing deliveryHealth and transitions
    //    `Sending` timeline -> `Error`, without overwriting an already `Acknowledged` row.
    let tl_fail = seed_timeline_row(&pool, "Sending").await?;
    let (st, fail_res) = send(
        &cc,
        "POST",
        "/notification/custom-channel/send",
        &[ck_hdr],
        Some(json!({
            "customNotificationChannelId": ch_http_fail.to_string(),
            "eventType": "Incident",
            "payload": { "id": 99 },
            "userOnCallLogTimelineId": tl_fail.to_string(),
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(fail_res["ok"], json!(false));
    assert_eq!(fail_res["statusCode"], json!(500));
    let fail_health: Value = sqlx::query_scalar(
        r#"SELECT "deliveryHealth" FROM "CustomNotificationChannel" WHERE _id = $1"#,
    )
    .bind(ch_http_fail)
    .fetch_one(&pool)
    .await?;
    assert_eq!(fail_health["failure"], json!("http-status"));
    assert_eq!(fail_health["statusCode"], json!(500));
    assert!(fail_health["failingSince"].is_string());
    let tl_fail_status: String =
        sqlx::query_scalar(r#"SELECT status FROM "UserOnCallLogTimeline" WHERE _id = $1"#)
            .bind(tl_fail)
            .fetch_one(&pool)
            .await?;
    assert_eq!(tl_fail_status, "Error");

    http_srv.abort();
    Ok(())
}

/// Writes what an admin saved on another server, so this one only learns of it by reading it.
async fn save_settings_elsewhere(pool: &PgPool, name: &str, email: &str) -> TestResult {
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "brandingProductName" = $2, "helpAndSupport" = jsonb_build_object('supportEmail', $3::text)
           WHERE _id = $1"#,
    )
    .bind(Uuid::nil())
    .bind(name)
    .bind(email)
    .execute(pool)
    .await?;
    Ok(())
}

/// The branding held once the read started for `now` landed.
async fn branding_once_read(
    store: &Arc<PgGovernanceStore>,
    now: DateTime<Utc>,
    name: &str,
) -> TestResult {
    for _ in 0..500 {
        let held = store.held_branding_at(now);
        if held.is_some_and(|branding| branding.product_name.as_deref() == Some(name)) {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Err(format!("{name} was never shown").into())
}

/// The installation's name and its help settings are kept for thirty seconds, then read again
/// (#16862): a page shows what is held and never waits for the database, what another server
/// saved shows within that time, and an outage of the database changes neither.
#[tokio::test]
async fn branding_and_help_settings_saved_elsewhere_show_within_thirty_seconds() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let store = Arc::new(PgGovernanceStore::new(pool.clone(), ch.clone(), None));
    let started = Utc::now();
    let after = |seconds| started + ChronoDuration::seconds(seconds);
    let email = |address: &str| Some(json!({ "supportEmail": address }));
    save_settings_elsewhere(&pool, "Acme", "help@acme.test").await?;

    // A page before the first read shows OneUptime's own, and starts that read.
    assert!(store.held_branding_at(started).is_none());
    branding_once_read(&store, started, "Acme").await?;
    assert_eq!(
        store.load_help_and_support_at(started).await,
        email("help@acme.test")
    );

    // Another server saves new ones: this one shows what it holds until that is old.
    save_settings_elsewhere(&pool, "Acme Cloud", "care@acme.test").await?;
    let name = |branding: Option<Arc<ShownBranding>>| branding?.product_name.clone();
    assert_eq!(
        name(store.branding_at(after(29)).await).as_deref(),
        Some("Acme")
    );
    assert_eq!(
        name(store.held_branding_at(after(29))).as_deref(),
        Some("Acme")
    );
    assert_eq!(
        store.load_help_and_support_at(after(29)).await,
        email("help@acme.test")
    );
    // Then a page is still answered with it at once, while the new one is read for the next.
    assert_eq!(
        name(store.held_branding_at(after(30))).as_deref(),
        Some("Acme")
    );
    branding_once_read(&store, after(30), "Acme Cloud").await?;
    assert_eq!(
        store.load_help_and_support_at(after(30)).await,
        email("care@acme.test")
    );

    // The database is away: what was read before stays, and the branding is not asked for again
    // for five seconds. The help settings are, as soon as the next person asks.
    sqlx::raw_sql(r#"ALTER TABLE "GlobalConfig" RENAME TO "GlobalConfigAway""#)
        .execute(&pool)
        .await?;
    assert_eq!(
        name(store.branding_at(after(60)).await).as_deref(),
        Some("Acme Cloud")
    );
    assert_eq!(
        store.load_help_and_support_at(after(60)).await,
        email("care@acme.test")
    );
    sqlx::raw_sql(r#"ALTER TABLE "GlobalConfigAway" RENAME TO "GlobalConfig""#)
        .execute(&pool)
        .await?;
    save_settings_elsewhere(&pool, "Acme One", "one@acme.test").await?;
    assert_eq!(
        name(store.branding_at(after(64)).await).as_deref(),
        Some("Acme Cloud")
    );
    assert_eq!(
        name(store.held_branding_at(after(64))).as_deref(),
        Some("Acme Cloud")
    );
    assert_eq!(
        store.load_help_and_support_at(after(61)).await,
        email("one@acme.test")
    );
    assert_eq!(
        name(store.branding_at(after(65)).await).as_deref(),
        Some("Acme One")
    );

    // What was never read, and cannot be, is OneUptime's own.
    let nothing_read = PgGovernanceStore::new(closed_pool().await, ch, None);
    assert!(nothing_read.branding_at(started).await.is_none());
    assert_eq!(nothing_read.load_help_and_support_at(started).await, None);
    Ok(())
}

/// What is stored and today's rules refuse is not shown (`readWhiteLabelSettings`), and what is
/// shown says of a logo whether an email can carry it: a mail reader draws no SVG or WebP.
#[tokio::test]
async fn only_the_branding_todays_rules_allow_is_shown() -> TestResult {
    let png = format!("data:image/png;base64,{PNG_1X1_B64}");
    let svg = format!(
        "data:image/svg+xml;base64,{}",
        BASE64_STD.encode(r#"<svg xmlns="http://www.w3.org/2000/svg"/>"#)
    );
    let stored = |logo: &str, website: &str| BrandingSettings {
        product_name: Some("  Acme  ".to_string()),
        website_url: Some(website.to_string()),
        logo_data_url: Some(logo.to_string()),
        dark_logo_data_url: Some("not an image".to_string()),
        favicon_data_url: Some(png.clone()),
        updated_at: chrono::DateTime::from_timestamp_millis(1_700_000_000_000),
    };
    let shown = ShownBranding::of(&stored(&png, "https://acme.test")).product_branding();
    assert_eq!(
        shown,
        ProductBranding {
            product_name: Some("Acme".to_string()),
            website_url: Some("https://acme.test".to_string()),
            logo_url: Some("/api/branding/logo?v=1700000000000".to_string()),
            is_logo_email_safe: true,
            dark_logo_url: None,
            favicon_url: Some("/api/branding/favicon?v=1700000000000".to_string()),
        }
    );
    let drawn = ShownBranding::of(&stored(&svg, "javascript:alert(1)")).product_branding();
    assert_eq!(drawn.website_url, None);
    assert!(drawn.logo_url.is_some());
    assert!(!drawn.is_logo_email_safe);

    // Saved here, it shows here at once, in place of what is on its way from the database.
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let store = Arc::new(PgGovernanceStore::new(pool, ch, None));
    store
        .save_branding(&stored(&png, "https://acme.test"))
        .await?;
    let held = store.held_branding().ok_or("nothing is held")?;
    assert_eq!(held.product_branding(), shown);
    Ok(())
}

/// Whether the license held right now allows a white label, for what waits for no database
/// (#16862): no until the license is read, which asking starts, and again once what was read is
/// a minute old.
#[tokio::test]
async fn the_white_label_is_asked_of_the_license_held() -> TestResult {
    let now = Utc::now();
    let allows_once_read = |provider: Arc<LicenseProvider>, at: DateTime<Utc>| async move {
        for _ in 0..500 {
            if provider.is_white_label_allowed_cached(false, at) {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        false
    };
    let provider = make_license_provider(true, true)?;
    assert!(!provider.is_white_label_allowed_cached(false, now));
    assert!(allows_once_read(Arc::clone(&provider), now).await);
    // What is held is judged at the moment it is asked: it stops with the license's grace.
    assert!(provider.is_white_label_allowed_cached(false, now + ChronoDuration::seconds(10)));
    assert!(!provider.is_white_label_allowed_cached(false, now + ChronoDuration::days(90)));
    // OneUptime Cloud is nobody's white label.
    assert!(!provider.is_white_label_allowed_cached(true, now));
    // A license that does not allow one never does.
    let plain = make_license_provider(true, false)?;
    let _ = plain.get_snapshot(now).await;
    assert!(!plain.is_white_label_allowed_cached(false, now));
    Ok(())
}

/// A project with its audit logs on or off, and one that keeps none of what OneUptime does itself.
async fn insert_audited_project(
    pool: &PgPool,
    plan: &str,
    enabled: bool,
) -> Result<Uuid, sqlx::Error> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName", "enableAuditLogs", "storeSystemEventsInAuditLogs")
           VALUES ($1, 1, 'Renamed', $2, $3, $4, false)"#,
    )
    .bind(project_id)
    .bind(project_id.to_string())
    .bind(plan)
    .bind(enabled)
    .execute(pool)
    .await?;
    Ok(project_id)
}

/// `actor_type`'s change of the project's `field` from `before` to `after`.
fn project_update(
    project_id: Uuid,
    actor_type: &str,
    field: &str,
    (before, after): (Value, Value),
) -> AuditUpdate {
    AuditUpdate {
        event: AuditEvent {
            table_name: "Project".to_string(),
            operation: "update".to_string(),
            record_id: project_id.to_string(),
            tenant_id: Some(project_id.to_string()),
            user_id: None,
            actor_type: actor_type.to_string(),
            actor_id: None,
            api_key_name: None,
            mcp_client_name: None,
            workflow_name: None,
            workflow_run_as_audit: None,
        },
        before: Map::from_iter([(field.to_string(), before)]),
        after: Map::from_iter([(field.to_string(), after)]),
        include_columns: Vec::new(),
    }
}

/// Who turned a project's audit logs on or off is recorded (#16870): off, although they are off
/// by then, and on, although this server still remembers them off. Only where the project has
/// audit logs at all, though - on the Enterprise plan, or with a license for them - and what
/// OneUptime did itself only where the project keeps that. No other change of a project whose
/// audit logs are off is.
#[tokio::test]
async fn an_audit_log_switch_is_recorded_where_the_project_has_audit_logs() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let recorder = |license: Arc<LicenseProvider>, is_billing_enabled| {
        PgAuditLogRecorder::new(pool.clone(), ch.clone(), license, is_billing_enabled)
    };
    let switched = |project_id, actor_type, on: bool| {
        let values = (json!(!on), json!(on));
        project_update(project_id, actor_type, "enableAuditLogs", values)
    };

    // The Free plan has no audit logs, and neither has a server whose license lapsed.
    let cloud = recorder(make_license_provider(true, false)?, true);
    let free = insert_audited_project(&pool, "Free", false).await?;
    let unlicensed = recorder(make_license_provider(false, false)?, false);
    let self_hosted = insert_audited_project(&pool, "Free", false).await?;
    for on in [true, false] {
        assert!(
            !cloud
                .record_update_event(&switched(free, "User", on), now)
                .await?
        );
        let update = switched(self_hosted, "User", on);
        assert!(!unlicensed.record_update_event(&update, now).await?);
    }

    // Off by now, and so remembered from here on.
    let project_id = insert_audited_project(&pool, "Enterprise", false).await?;
    let turned_off = switched(project_id, "User", false);
    assert!(cloud.record_update_event(&turned_off, now).await?);
    // OneUptime's own change is kept nowhere here, and a rename is no switch.
    let by_oneuptime = switched(project_id, "System", false);
    assert!(!cloud.record_update_event(&by_oneuptime, now).await?);
    let renamed = project_update(project_id, "User", "name", (json!("Old"), json!("Renamed")));
    assert!(!cloud.record_update_event(&renamed, now).await?);
    assert!(!cloud.record_event(&renamed.event, now).await?);

    // Turned on elsewhere: remembered off here for up to a minute.
    sqlx::query(r#"UPDATE "Project" SET "enableAuditLogs" = true WHERE _id = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    assert!(!cloud.record_update_event(&renamed, now).await?);
    let turned_on = switched(project_id, "User", true);
    assert!(cloud.record_update_event(&turned_on, now).await?);

    store_queued_entries(&pool, &ch).await?;
    let recorded = format!(
        "SELECT toString(projectId) AS project, changes FROM {AUDIT_LOG_CH_TABLE} ORDER BY _id"
    );
    let switch = |on: bool| {
        json!([{ "field": "enableAuditLogs", "oldValue": !on, "newValue": on }]).to_string()
    };
    assert_eq!(
        ch.query_json_rows::<Value>(&recorded).await?,
        [false, true].map(|on| json!({ "project": project_id.to_string(), "changes": switch(on) }))
    );
    Ok(())
}

/// An update that comes without the values it replaced is recorded as made: which of the
/// record's values are new nothing says, and none is passed off as new (#16870).
#[tokio::test]
async fn an_update_without_its_earlier_values_is_recorded_with_no_changes() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch)) = clickhouse::fresh_audit_clickhouse().await? else {
        return Ok(());
    };
    let license = make_license_provider(true, false)?;
    let recorder = PgAuditLogRecorder::new(pool.clone(), ch.clone(), license, true);
    let project_id = insert_audited_project(&pool, "Enterprise", true).await?;
    let renamed = project_update(project_id, "User", "name", (json!("Old"), json!("Renamed")));
    recorder.emit_audit(renamed.event.clone()).await;
    recorder.record_update(renamed).await;

    store_queued_entries(&pool, &ch).await?;
    let recorded =
        format!("SELECT action, resourceName, changes FROM {AUDIT_LOG_CH_TABLE} ORDER BY _id");
    let change = json!([{ "field": "name", "oldValue": "Old", "newValue": "Renamed" }]);
    // The one that knows its earlier name goes by that.
    assert_eq!(
        ch.query_json_rows::<Value>(&recorded).await?,
        [("Renamed", "[]".to_string()), ("Old", change.to_string())].map(|(name, changes)| {
            json!({ "action": "Update", "resourceName": name, "changes": changes })
        })
    );
    Ok(())
}

/// The service every change of a record goes through, with `recorder` behind it as the app wires
/// the two.
fn audited_service(
    pool: &PgPool,
    recorder: PgAuditLogRecorder,
) -> Result<PgService, Box<dyn std::error::Error>> {
    let recorder = Arc::new(recorder);
    let cell = Arc::new(PgAuditRecorderCell::default());
    cell.set(Arc::clone(&recorder));
    let mut hooks = PgHookRegistry::new();
    register_governance_model_hooks(&mut hooks, cell)?;
    let config = PgServiceConfig {
        hooks,
        audit_emitter: Some(recorder),
        ..PgServiceConfig::default()
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    Ok(PgService::new(executor, config))
}

/// Alice, who is on a team of `project`, and a write made in her name.
async fn insert_alice(
    pool: &PgPool,
    project: Uuid,
) -> Result<(Uuid, InteractionProps), sqlx::Error> {
    let alice = Uuid::new_v4();
    sqlx::query(
        r#"WITH "alice" AS (
               INSERT INTO "User" (_id, version, name, email, slug)
               VALUES ($1, 1, 'Alice', 'alice@acme.test', 'alice')
               RETURNING _id
           )
           INSERT INTO "TeamMember" (_id, version, "projectId", "userId", "hasAcceptedInvitation")
           SELECT gen_random_uuid(), 1, $2, "alice"._id, true FROM "alice""#,
    )
    .bind(alice)
    .bind(project)
    .execute(pool)
    .await?;
    let by_alice = InteractionProps::for_user(alice.to_string(), None::<String>).on_behalf_of();
    Ok((alice, by_alice))
}

/// A ClickHouse that takes every connection and answers nothing, while the listener is held.
async fn hung_clickhouse(
) -> Result<(tokio::net::TcpListener, ClickHouseClient), Box<dyn std::error::Error>> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    Ok((listener, ClickHouseClient::new(ClickHouseConfig::new(url))?))
}

/// While ClickHouse hangs, a label is made and a person signs in as fast as ever: what the audit
/// log is to say of it waits in the queue, and a worker stores each entry once, however often it
/// tries (#17261).
#[tokio::test]
async fn no_change_and_no_sign_in_waits_for_clickhouse() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let (_hung, hung_ch) = hung_clickhouse().await?;
    let license = make_license_provider(true, false)?;
    let recorder =
        || PgAuditLogRecorder::new(pool.clone(), hung_ch.clone(), Arc::clone(&license), true);
    let service = audited_service(&pool, recorder())?;
    let project_id = insert_audited_project(&pool, "Enterprise", true).await?;
    let (alice, by_alice) = insert_alice(&pool, project_id).await?;
    let of_alice = |action: SessionAuditAction| {
        let owner = SessionOwner::User { user_id: alice };
        vec![SessionAuditEvent::new(action, Uuid::new_v4(), owner)]
    };

    let started = std::time::Instant::now();
    let label = json!({ "projectId": project_id, "name": "Payments", "color": "#0000ff" });
    let table = find_table("Label").ok_or("no such table")?;
    service
        .create(table, serde_json::from_value(label)?, &by_alice, vec![])
        .await?;
    recorder()
        .record_session_events(of_alice(SessionAuditAction::SignIn))
        .await;
    // Nothing that waits for ClickHouse is done as soon.
    assert!(started.elapsed() < std::time::Duration::from_secs(4));

    // She signs out of 101 projects at once, an entry for each: a hundred of them to a job.
    sqlx::query(
        r#"WITH "projects" AS (
               INSERT INTO "Project" (_id, version, name, slug, "planName", "enableAuditLogs")
               SELECT gen_random_uuid(), 1, 'One of many', 'one-of-many-' || n, 'Enterprise', true
               FROM generate_series(1, 100) n
               RETURNING _id
           )
           INSERT INTO "TeamMember" (_id, version, "projectId", "userId", "hasAcceptedInvitation")
           SELECT gen_random_uuid(), 1, "projects"._id, $1, true FROM "projects""#,
    )
    .bind(alice)
    .execute(&pool)
    .await?;
    recorder()
        .record_session_events(of_alice(SessionAuditAction::SignOut))
        .await;

    let queued: Vec<Value> = sqlx::query_scalar(
        r#"SELECT "payload" FROM "ou_jobs" WHERE "queue" = 'AuditLogWrite' ORDER BY "id""#,
    )
    .fetch_all(&pool)
    .await?;
    let entries = queued
        .iter()
        .map(|job| job["data"]["rows"].as_array().map_or(0, Vec::len));
    assert_eq!(entries.collect::<Vec<_>>(), [1, 1, 100, 1]);

    for job in &queued {
        for attempt in [1, 2] {
            store_audit_log_entries(&ch, job, attempt).await?;
        }
    }
    let recorded: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT action, any(resourceName) AS name, any(userName) AS person,
                    toString(count()) AS entries, toString(uniqExact(_id)) AS ids
             FROM {AUDIT_LOG_CH_TABLE} GROUP BY action ORDER BY action"
        ))
        .await?;
    let by_alice = |action: &str, name: &str, entries: &str| {
        json!({
            "action": action,
            "name": name,
            "person": "Alice",
            "entries": entries,
            "ids": entries,
        })
    };
    assert_eq!(
        recorded,
        [
            by_alice("Create", "Payments", "1"),
            by_alice("SignIn", "Unknown device", "1"),
            by_alice("SignOut", "Unknown device", "101"),
        ]
    );
    Ok(())
}

/// An entry says who made the change in the words the dashboard's filters ask for (#16976): an API
/// key and an assistant's connection by their ID and name, the assistant's with the person it acted
/// for, a workflow and a server admin as what they are.
#[tokio::test]
async fn an_entry_names_the_api_key_the_assistant_or_the_workflow_behind_the_change() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let license = make_license_provider(true, false)?;
    let recorder = PgAuditLogRecorder::new(pool.clone(), ch.clone(), license, true);
    let service = audited_service(&pool, recorder)?;
    let project = insert_audited_project(&pool, "Enterprise", true).await?;
    let (alice, by_alice) = insert_alice(&pool, project).await?;
    let [key, connection, workflow] = [(); 3].map(|()| Uuid::new_v4().to_string());
    let callers = [
        (
            InteractionProps::for_api_key(project.to_string(), &key, Some("Deploys")),
            json!({ "userType": "API", "apiKeyId": key, "apiKeyName": "Deploys" }),
        ),
        (
            InteractionProps {
                mcp_oauth_grant_id: Some(connection.clone()),
                mcp_client_name: Some("Claude".to_string()),
                ..by_alice.clone()
            },
            json!({
                "userType": "User",
                "userName": "Alice",
                "mcpOAuthGrantId": connection,
                "mcpClientName": "Claude",
            }),
        ),
        (
            InteractionProps {
                user_type: UserType::Workflow,
                workflow_id: Some(workflow.clone()),
                workflow_name: Some("Nightly".to_string()),
                ..InteractionProps::public()
            },
            json!({ "userType": "Workflow", "workflowId": workflow, "workflowName": "Nightly" }),
        ),
        (
            InteractionProps::master_admin(Some(alice)),
            json!({ "userType": "MasterAdmin", "userName": "Alice" }),
        ),
        (by_alice, json!({ "userType": "User", "userName": "Alice" })),
    ];
    let labels = find_table("Label").ok_or("no labels")?;
    for (index, (caller, _)) in callers.iter().enumerate() {
        let row = json!({
            "projectId": project.to_string(),
            "name": format!("Label {index}"),
            "color": "#0000ff",
        });
        let row = serde_json::from_value(row)?;
        let caller = caller.on_behalf_of();
        service.create(labels, row, &caller, vec![]).await?;
    }

    store_queued_entries(&pool, &ch).await?;
    let entries: Vec<Map<String, Value>> = ch
        .query_json_rows(&format!(
            "SELECT userType, userName, apiKeyId, apiKeyName, mcpOAuthGrantId, mcpClientName,
                    workflowId, workflowName
             FROM {AUDIT_LOG_CH_TABLE} ORDER BY resourceName"
        ))
        .await?;
    let said: Vec<Value> = entries
        .into_iter()
        .map(|entry| entry.into_iter().filter(|(_, value)| !value.is_null()))
        .map(|named| Value::Object(named.collect()))
        .collect();
    assert_eq!(said, callers.map(|(_, says)| says));
    Ok(())
}

/// Nothing can read a deleted record any more, so its entry says what it was called, all it held
/// and what it belonged to (#16912): a label, an incident's note, and one of the incident's owners.
#[tokio::test]
async fn a_deleted_record_is_in_the_audit_log_with_all_it_held() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let license = make_license_provider(true, false)?;
    let recorder = PgAuditLogRecorder::new(pool.clone(), ch.clone(), license, true);
    let service = audited_service(&pool, recorder)?;
    let project_id = insert_audited_project(&pool, "Enterprise", true).await?;
    let (alice, by_alice) = insert_alice(&pool, project_id).await?;
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"WITH "state" AS (
               INSERT INTO "IncidentState" (_id, version, "projectId", name, slug, color, "order")
               VALUES (gen_random_uuid(), 1, $1, 'Identified', 'identified', '#ff0000', 1)
               RETURNING _id
           ), "severity" AS (
               INSERT INTO "IncidentSeverity" (_id, version, "projectId", name, slug, color, "order")
               VALUES (gen_random_uuid(), 1, $1, 'Critical', 'critical', '#ff0000', 1)
               RETURNING _id
           )
           INSERT INTO "Incident" (_id, version, "projectId", title, slug,
                                   "currentIncidentStateId", "incidentSeverityId")
           SELECT $2, 1, $1, 'Checkout is down', 'checkout-is-down', "state"._id, "severity"._id
           FROM "state", "severity""#,
    )
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;

    let project_named = json!({ "_id": project_id.to_string(), "name": "Renamed" });
    let alice_named = json!({ "_id": alice.to_string(), "name": "Alice" });
    let of_incident = |field: &str, value: Value| {
        json!({
            "projectId": project_id.to_string(),
            "incidentId": incident_id.to_string(),
            field: value,
        })
    };
    let label = json!({
        "projectId": project_id.to_string(),
        "name": "Payments",
        "description": "Card payments",
        "color": "#0000ff",
    });
    for (table, row) in [
        ("Label", label),
        (
            "IncidentInternalNote",
            of_incident("note", json!("Rolled back")),
        ),
        (
            "IncidentOwnerUser",
            of_incident("userId", json!(alice.to_string())),
        ),
    ] {
        let table = find_table(table).ok_or(table)?;
        let row = serde_json::from_value(row)?;
        let created = service.create(table, row, &by_alice, vec![]).await?;
        let id = created.record["_id"].as_str().ok_or("no id")?.parse()?;
        let deleted = service
            .delete_one_by_id(table, id, false, &by_alice)
            .await?;
        assert_eq!(deleted, 1);
    }

    store_queued_entries(&pool, &ch).await?;
    let entries: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT resourceType, resourceName, rootResourceType, rootResourceId, userName, changes
             FROM {AUDIT_LOG_CH_TABLE} WHERE action = 'Delete' ORDER BY _id"
        ))
        .await?;
    let [label, note, owner] = entries.as_slice() else {
        return Err(format!("three entries were expected, not {entries:?}").into());
    };
    let held = |entry: &Value| -> Result<Value, serde_json::Error> {
        let changes = entry["changes"].as_str().unwrap_or_default();
        let changes: Vec<Value> = serde_json::from_str(changes)?;
        let fields = changes.iter().map(|change| {
            let field = change["field"].as_str().unwrap_or_default();
            (field.to_string(), change["oldValue"].clone())
        });
        Ok(Value::Object(fields.collect()))
    };

    // A label says who made it, and nothing that nobody may read or that was never set.
    assert_eq!(label["resourceName"], json!("Payments"));
    assert_eq!(label["rootResourceType"], json!("Label"));
    assert_eq!(label["userName"], json!("Alice"));
    assert_eq!(
        held(label)?,
        json!({
            "name": "Payments",
            "description": "Card payments",
            "color": "#0000ff",
            "isArchived": false,
            "createdByUser": alice_named,
            "project": project_named,
        })
    );
    // A note has no name, and an owner is called by theirs; both are filed under the incident.
    let incident_named = json!({ "_id": incident_id.to_string() });
    assert_eq!(note["resourceName"], Value::Null);
    assert_eq!(
        held(note)?,
        json!({
            "note": "Rolled back",
            "incident": incident_named,
            "incidentId": incident_id.to_string(),
            "attachments": [],
            "project": project_named,
        })
    );
    assert_eq!(owner["resourceName"], json!("Alice"));
    for child in [note, owner] {
        assert_eq!(child["rootResourceType"], json!("Incident"));
        assert_eq!(child["rootResourceId"], json!(incident_id.to_string()));
    }
    Ok(())
}

/// A record that another one names is in the audit log by its id, and by its name where the request
/// said it: the same however a request names it, and without what else it sent of it.
#[test]
fn a_related_record_is_named_the_same_however_a_request_names_it() {
    let id = "e0000000-0000-4000-8000-000000000001";
    let by_id = json!({ "_id": id });
    for (sent, recorded) in [
        (json!(id), by_id.clone()),
        (json!({ "id": id }), by_id),
        (
            json!({ "_id": id, "name": "Payments", "color": "#0000ff" }),
            json!({ "_id": id, "name": "Payments" }),
        ),
    ] {
        let created = Map::from_iter([("labels".to_string(), json!([sent]))]);
        assert_eq!(
            build_redacted_audit_changes("Create", find_table("Incident"), None, Some(&created)),
            [json!({ "field": "labels", "newValue": [recorded] })]
        );
    }
}

/// A change made through the service is in the audit log with what it changed, and a record written
/// back as it was is not (#16870). Once the project's audit logs are off nothing is, but who turned
/// them off, and who turned them on again.
#[tokio::test]
async fn a_change_is_in_the_audit_log_with_what_it_changed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let license = make_license_provider(true, false)?;
    let recorder = PgAuditLogRecorder::new(pool.clone(), ch.clone(), license, true);
    let service = audited_service(&pool, recorder)?;
    let project_id = insert_audited_project(&pool, "Enterprise", true).await?;
    let (_, by_alice) = insert_alice(&pool, project_id).await?;
    let label_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" (_id, version, "projectId", name, slug, color)
           VALUES ($1, 1, $2, 'Blue', 'blue', '#0000ff')"#,
    )
    .bind(label_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let label = ("Label", label_id);
    let project = ("Project", project_id);
    let red = json!({ "name": "Red", "color": "#0000ff" });
    for ((table, id), change) in [
        (label, red.clone()),
        (label, red),
        (project, json!({ "enableAuditLogs": false })),
        (label, json!({ "name": "Unseen" })),
        (project, json!({ "enableAuditLogs": true })),
    ] {
        let table = find_table(table).ok_or(table)?;
        let change = serde_json::from_value(change)?;
        service
            .update_one_by_id(table, id, change, None, &by_alice)
            .await?;
    }

    store_queued_entries(&pool, &ch).await?;
    let entries = format!(
        "SELECT resourceType, resourceName, action, changes FROM {AUDIT_LOG_CH_TABLE} ORDER BY _id"
    );
    let changed = |resource: (&str, &str), field: &str, values: (Value, Value)| {
        let change = json!([{ "field": field, "oldValue": values.0, "newValue": values.1 }]);
        json!({
            "resourceType": resource.0,
            "resourceName": resource.1,
            "action": "Update",
            "changes": change.to_string(),
        })
    };
    let project = ("Project", "Renamed");
    assert_eq!(
        ch.query_json_rows::<Value>(&entries).await?,
        [
            // A rename is found under the name the record had.
            changed(("Label", "Blue"), "name", (json!("Blue"), json!("Red"))),
            changed(project, "enableAuditLogs", (json!(true), json!(false))),
            changed(project, "enableAuditLogs", (json!(false), json!(true))),
        ]
    );
    Ok(())
}

/// Bob, one of `project`'s people, and how it pages him.
struct PagedBob {
    id: Uuid,
    /// A verified number, and one that is not.
    numbers: [Uuid; 2],
    /// A verified address, and one that is not.
    addresses: [Uuid; 2],
    webhook: Uuid,
    /// The rule that has him sent a text message.
    rule: Uuid,
}

async fn insert_paged_bob(pool: &PgPool, project: Uuid) -> Result<PagedBob, sqlx::Error> {
    let bob = PagedBob {
        id: Uuid::new_v4(),
        numbers: [Uuid::new_v4(), Uuid::new_v4()],
        addresses: [Uuid::new_v4(), Uuid::new_v4()],
        webhook: Uuid::new_v4(),
        rule: Uuid::new_v4(),
    };
    sqlx::query(
        r#"WITH "bob" AS (
               INSERT INTO "User" (_id, version, name, email, slug)
               VALUES ($2, 1, 'Bob', 'bob@acme.test', 'bob')
           ), "numbers" AS (
               INSERT INTO "UserSMS" (_id, version, "projectId", "userId", phone, "verificationCode",
                                      "isVerified")
               VALUES ($3, 1, $1, $2, '+15550100111', '889911', true),
                      ($4, 1, $1, $2, '+15550100222', '889911', false)
           ), "addresses" AS (
               INSERT INTO "UserEmail" (_id, version, "projectId", "userId", email,
                                        "verificationCode", "isVerified")
               VALUES ($5, 1, $1, $2, 'bob.at.home@private.test', '889911', true),
                      ($6, 1, $1, $2, 'bob.at.home.too@private.test', '889911', false)
           ), "webhook" AS (
               INSERT INTO "UserWebhook" (_id, version, "projectId", "userId", name, "webhookUrl")
               VALUES ($7, 1, $1, $2, 'Lamp at bob.at.home', 'https://lamp.private.test/889911')
           )
           INSERT INTO "UserNotificationRule" (_id, version, "projectId", "userId", "ruleType",
                                               "userSmsId")
           VALUES ($8, 1, $1, $2, 'When incident on-call policy is executed', $3)"#,
    )
    .bind(project)
    .bind(bob.id)
    .bind(bob.numbers[0])
    .bind(bob.numbers[1])
    .bind(bob.addresses[0])
    .bind(bob.addresses[1])
    .bind(bob.webhook)
    .bind(bob.rule)
    .execute(pool)
    .await?;
    Ok(bob)
}

/// What an administrator does to the ways a member is reached, and to when OneUptime pages them, is
/// in the audit log with who did it (#16808). Everybody who runs the project may read it, so no
/// number, address or webhook of the member's is: an entry says whose it is and whether it is
/// verified, whatever the change hands over.
#[tokio::test]
async fn how_a_member_is_paged_is_in_the_audit_log_without_their_number() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let license = make_license_provider(true, false)?;
    let recorder = PgAuditLogRecorder::new(pool.clone(), ch.clone(), license, true);
    let project_id = insert_audited_project(&pool, "Enterprise", true).await?;
    let (alice, by_alice) = insert_alice(&pool, project_id).await?;
    let bob = insert_paged_bob(&pool, project_id).await?;
    let by_alice_event = |table: &str, operation: &str, record_id: Uuid| AuditEvent {
        table_name: table.to_string(),
        operation: operation.to_string(),
        record_id: record_id.to_string(),
        user_id: Some(alice.to_string()),
        ..project_update(project_id, "User", "", (Value::Null, Value::Null)).event
    };
    let whole_row = async |table: &str, id: Uuid| -> Result<Map<String, Value>, sqlx::Error> {
        let sql = format!(r#"SELECT row_to_json(t) FROM "{table}" t WHERE _id = $1"#);
        let row: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_one(&pool)
            .await?;
        Ok(row.as_object().cloned().unwrap_or_default())
    };

    // A number and an address, each added, changed - one removed, and another in its place - and
    // removed.
    let methods = [("UserSMS", bob.numbers), ("UserEmail", bob.addresses)];
    for (table, records) in methods {
        for id in records {
            let added = by_alice_event(table, "create", id);
            recorder.emit_audit(added).await;
            let removed = by_alice_event(table, "delete", id);
            let row = whole_row(table, id).await?;
            recorder.record_delete(removed, row).await;
        }
    }
    // One removed by a delete that hands nothing over, and a change that names what it wrote.
    let removed = by_alice_event("UserWebhook", "delete", bob.webhook);
    recorder.emit_audit(removed).await;
    let row = whole_row("UserSMS", bob.numbers[0]).await?;
    recorder
        .record_update(AuditUpdate {
            event: by_alice_event("UserSMS", "update", bob.numbers[0]),
            before: Map::new(),
            include_columns: row.keys().cloned().collect(),
            after: Map::from_iter([("phone".to_string(), row["phone"].clone())]),
        })
        .await;

    // When he is paged: a rule added, changed - from his number to his address, by a request that
    // says more of the two than their ids - and removed.
    let added = by_alice_event("UserNotificationRule", "create", bob.rule);
    recorder.emit_audit(added).await;
    let number = json!({ "_id": bob.numbers[0], "phone": "+15550100111" });
    let address = json!({ "_id": bob.addresses[0], "email": "bob.at.home@private.test" });
    recorder
        .record_update(AuditUpdate {
            event: by_alice_event("UserNotificationRule", "update", bob.rule),
            before: Map::from_iter([
                ("notifyAfterMinutes".to_string(), json!(0)),
                ("userSms".to_string(), number),
            ]),
            after: Map::from_iter([
                ("notifyAfterMinutes".to_string(), json!(5)),
                ("userSms".to_string(), Value::Null),
                ("userEmail".to_string(), address),
            ]),
            include_columns: Vec::new(),
        })
        .await;
    let removed = by_alice_event("UserNotificationRule", "delete", bob.rule);
    let row = whole_row("UserNotificationRule", bob.rule).await?;
    recorder.record_delete(removed, row).await;
    // His ladder saved as a whole names him, and no rule and nothing that changed.
    let saved = by_alice_event("UserNotificationRule", "update", bob.id);
    recorder.emit_audit(saved).await;
    // The database's own writes tell of none of it: these tables have no audit log.
    let service = audited_service(&pool, recorder)?;
    let table = find_table("UserNotificationRule").ok_or("no such table")?;
    let change = Map::from_iter([("notifyAfterMinutes".to_string(), json!(10))]);
    let change = serde_json::from_value(Value::Object(change))?;
    service
        .update_one_by_id(table, bob.rule, change, None, &by_alice)
        .await?;

    store_queued_entries(&pool, &ch).await?;
    let entries: Vec<Value> = ch
        .query_json_rows(&format!("SELECT * FROM {AUDIT_LOG_CH_TABLE} ORDER BY _id"))
        .await?;
    for private in ["5550100", "bob.at.home", "lamp", "889911"] {
        let row = entries.iter().find(|row| row.to_string().contains(private));
        assert_eq!(row, None, "{private}");
    }
    let columns = [
        "action",
        "resourceType",
        "resourceId",
        "resourceName",
        "rootResourceId",
        "userName",
        "userEmail",
        "changes",
    ];
    let recorded: Vec<Value> = entries
        .iter()
        .map(|row| columns.iter().map(|column| row[column].clone()).collect())
        .collect();
    let entry = |action: &str, resource: &str, id: Uuid, changes: Value| {
        let changes = changes.to_string();
        json!([
            action,
            resource,
            id,
            null,
            id,
            "Alice",
            "alice@acme.test",
            changes
        ])
    };
    let mut expected = Vec::new();
    for (resource, records) in [
        ("Phone Number for SMS Notifications", bob.numbers),
        ("Email for Notifications", bob.addresses),
    ] {
        for (id, is_verified) in records.into_iter().zip([true, false]) {
            for (action, key) in [("Create", "newValue"), ("Delete", "oldValue")] {
                let held = json!([
                    { "field": "isVerified", key: is_verified },
                    { "field": "userId", key: bob.id },
                ]);
                expected.push(entry(action, resource, id, held));
            }
        }
    }
    let whose = json!([{ "field": "userId", "oldValue": bob.id }]);
    expected.push(entry("Delete", "Webhook", bob.webhook, whose));
    let rule = |action: &str, changes: Value| entry(action, "Notification Rule", bob.rule, changes);
    let held = |key: &str| {
        json!([
            { "field": "isOptOut", key: false },
            { "field": "notifyAfterMinutes", key: 0 },
            { "field": "pushNotificationLevel", key: "Critical" },
            { "field": "repeatEveryMinutes", key: 0 },
            { "field": "ruleType", key: "When incident on-call policy is executed" },
            { "field": "userId", key: bob.id },
            { "field": "userSmsId", key: bob.numbers[0] },
        ])
    };
    let changed = json!([
        { "field": "notifyAfterMinutes", "oldValue": 0, "newValue": 5 },
        { "field": "userEmail", "oldValue": null, "newValue": { "_id": bob.addresses[0] } },
        { "field": "userSms", "oldValue": { "_id": bob.numbers[0] }, "newValue": null },
    ]);
    expected.extend([
        rule("Create", held("newValue")),
        rule("Update", changed),
        rule("Delete", held("oldValue")),
    ]);
    assert_eq!(recorded, expected);
    Ok(())
}

/// What OneUptime itself does by the thousand in some tables is left out of the audit log, as their
/// models say (`@EnableAuditLog({ create: false })`), and what a person does there is kept: the
/// verdict on a finding, and the stop of a packet capture (#16870).
#[tokio::test]
async fn oneuptimes_own_bookkeeping_is_left_out_of_the_audit_log() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let license = make_license_provider(true, false)?;
    let recorder = PgAuditLogRecorder::new(pool.clone(), ch.clone(), license, true);
    let project_id = insert_audited_project(&pool, "Enterprise", true).await?;
    let now = Utc::now();
    let changed = |table: &str, field: &str, names_it: bool| {
        let mut update = project_update(project_id, "User", field, (Value::Null, json!("new")));
        update.event.table_name = table.to_string();
        update.event.record_id = Uuid::new_v4().to_string();
        update.include_columns = names_it.then(|| field.to_string()).into_iter().collect();
        update
    };

    // OneUptime finds personal data, keeps when a connected MCP client was last used and how far
    // a capture has come.
    let mut found = changed("DataStoreFinding", "location", false).event;
    found.operation = "create".to_string();
    assert!(!recorder.record_event(&found, now).await?);
    for (table, field) in [
        ("McpOAuthGrant", "scope"),
        ("PacketCapture", "statusMessage"),
    ] {
        let update = changed(table, field, false);
        assert!(
            !recorder.record_update_event(&update, now).await?,
            "{table}"
        );
    }

    let verdict = changed("DataStoreFinding", "suppressedReason", false);
    assert!(recorder.record_update_event(&verdict, now).await?);
    // A capture's stop, as the route tells it: with the column it changed, named.
    let stop = changed("PacketCapture", "stopRequestedAt", true);
    assert!(recorder.record_update_event(&stop, now).await?);
    assert!(!recorder.record_event(&stop.event, now).await?);

    store_queued_entries(&pool, &ch).await?;
    let entries = format!("SELECT resourceType, changes FROM {AUDIT_LOG_CH_TABLE} ORDER BY _id");
    let recorded = |of: &str, field: &str| {
        let change = json!([{ "field": field, "oldValue": null, "newValue": "new" }]);
        json!({ "resourceType": of, "changes": change.to_string() })
    };
    assert_eq!(
        ch.query_json_rows::<Value>(&entries).await?,
        [
            recorded("Data Store Finding", "suppressedReason"),
            recorded("Packet Capture", "stopRequestedAt"),
        ]
    );
    Ok(())
}
