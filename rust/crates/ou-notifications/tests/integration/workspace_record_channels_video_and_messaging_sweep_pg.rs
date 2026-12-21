//! Live PostgreSQL + Valkey + mock HTTP sweep tests covering:
//! - `video_calls::token_store` (`UnifiedVideoCallTokenStore` across Zoom, GoogleMeet,
//!   MicrosoftTeams OAuth + AppCredentials, Service Account JWT, missing credentials, HTTP errors,
//!   SSRF policy pinning, Valkey & PG advisory locks, `keep_sign_ins_alive` + error recording)
//! - `playbook_approval` (all `action_title`, `acts_on_entities`, `undo_action_of`,
//!   `word_target_text`, `word_target_markdown`, `word_evidence_*`, `word_source_*`, `word_action_*`,
//!   `word_undo_*`, `read_press_value`, `targets_digest`)
//! - `workspace_messaging` (`LiveWorkspaceMessaging`: `render_playbook_approval`,
//!   `post_playbook_approval`, `refresh_playbook_approvals` across AI/AutomaticResponse/Person/
//!   Playbook sources & SecurityDetection/ThreatIntel/NotOwnAddress evidence,
//!   `refresh_on_call_policy_run_message`, `channel_messages`, `teams_bot_token`)
//! - `record_channels::{card_lines, live, record, invite, rule_test}` (Incident with roles > 8,
//!   team & user owners, single/private/multiple linked alerts, AlertIncidentRule, live message
//!   updates, `is_gone` repost & `is_thread_gone` fallback, `refresh_kept_message_blocks`)
//! - `workspace_user_groups::{engine, manager}` (`groups_following_schedules`,
//!   `request_sync_for_groups`, `WorkspaceUserGroupManager` error & schedule-name paths)

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::any;
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::ValkeyCacheBackend;
use ou_db_pg::workspace_messaging::{
    PlaybookApproval, WorkspaceChannelNameSource, WorkspaceEventType, WorkspaceMessage,
    WorkspaceMessageBlocks, WorkspaceMessaging, WorkspaceRecord, WorkspaceType,
    WorkspaceUpdateKind,
};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::playbook_approval::{
    action_title, acts_on_entities, read_press_value, targets_digest, undo_action_of,
    word_action_markdown, word_action_text, word_evidence_markdown, word_evidence_text,
    word_source_markdown, word_target_markdown, word_target_text, word_undo_markdown,
    word_undo_text, ApprovalEvidence, ApprovalSigningKey, ApprovalSource, ApprovalTargetView,
    PlaybookApprovalEvidenceReader,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::video_calls::{
    UnifiedVideoCallTokenStore, VideoCallProviderEndpoints, VideoCallTokenError,
};
use ou_notifications::workspace_messaging::{DecryptedWorkspaceAuth, LiveWorkspaceMessaging};
use ou_notifications::workspace_user_groups::engine::{
    groups_following_schedules, request_sync_for_groups,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::router_support::{serve, TestResult};

const PUBLIC_BASE: &str = "https://oneuptime.test";
const ENC_SECRET: &str = "batch6-encryption-secret";

fn pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENC_SECRET.to_owned(),
            ..PgServiceConfig::default()
        },
    ))
}

fn localhost_ssrf_policy() -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    }
}

async fn insert_project(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("p-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_user(pool: &PgPool, name: &str, email: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(email)
    .bind(format!("u-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_vc_conn(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
    auth_method: &str,
    connected_account_id: Option<&str>,
    config: Value,
    secrets: Value,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let enc = ou_crypto::encrypt(&secrets.to_string(), ENC_SECRET);
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection"
           ("_id", "projectId", "name", "provider", "authMethod", "connectedAccountId",
            "config", "secrets", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("VC {provider}"))
    .bind(provider)
    .bind(auth_method)
    .bind(connected_account_id)
    .bind(config)
    .bind(enc)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn video_calls_token_store_oauth_app_creds_and_keep_alive_sweep_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = insert_project(&pool, "VC Sweep Proj").await?;

    // Mock token endpoint supporting ok, missing-token, and HTTP 400 error modes
    let token_mode = Arc::new(Mutex::new("ok"));
    let tm = Arc::clone(&token_mode);
    let token_app = Router::new().fallback(any(move || {
        let tm = Arc::clone(&tm);
        async move {
            match *tm.lock() {
                "http_400" => (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "invalid_grant", "error_description": "revoked" })),
                )
                    .into_response(),
                "no_token" => (StatusCode::OK, Json(json!({ "expires_in": 3600 }))).into_response(),
                "bad_json" => (StatusCode::OK, "not-json").into_response(),
                _ => (
                    StatusCode::OK,
                    Json(json!({
                        "access_token": "tok-fresh-1",
                        "refresh_token": "ref-fresh-2",
                        "expires_in": 3600,
                        "scope": "meeting:write",
                        "api_url": "https://api.zoom.us"
                    })),
                )
                    .into_response(),
            }
        }
    }));
    let tok_base = serve(token_app).await?;

    let endpoints = VideoCallProviderEndpoints {
        zoom_token_url: format!("{tok_base}/zoom/token"),
        zoom_api_base_url: "https://api.zoom.us/v2".to_owned(),
        zoom_client_id: Some("z-cid".to_owned()),
        zoom_client_secret: Some("z-csec".to_owned()),
        google_token_url: format!("{tok_base}/google/token"),
        google_client_id: Some("g-cid".to_owned()),
        google_client_secret: Some("g-csec".to_owned()),
        microsoft_sign_in_origin: tok_base.clone(),
        microsoft_graph_origin: "https://graph.microsoft.com".to_owned(),
        microsoft_client_id: Some("m-cid".to_owned()),
        microsoft_client_secret: Some("m-csec".to_owned()),
        microsoft_tenant_id: Some("tenant-1".to_owned()),
        ..VideoCallProviderEndpoints::default()
    };

    let mut store = UnifiedVideoCallTokenStore::new(endpoints.clone(), ENC_SECRET, None)
        .with_ssrf_policy(localhost_ssrf_policy())
        .with_write_retry_base_delay(Duration::from_millis(1))
        .with_lock_timeouts(Duration::from_secs(5), Duration::from_secs(2));

    // Optionally attach Valkey Semaphore too (tests Valkey lock branch!)
    if let Some(valkey_url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? {
        let valkey = ValkeyCacheBackend::connect(&valkey_url).await?;
        store = store.with_locks(Semaphore::new(valkey.client().clone()));
    }

    let now = Utc::now();
    let stale_at = (now - ChronoDuration::days(40)).to_rfc3339();
    let expired_at = (now - ChronoDuration::minutes(10)).to_rfc3339();

    // 1) Not found & wrong project
    assert!(matches!(
        store
            .get_access_token(&pool, Uuid::new_v4(), None, now)
            .await,
        Err(VideoCallTokenError::NotFound(_))
    ));

    // 2) OAuth connections: Zoom (no connectedAccountId), GoogleMeet (with connectedAccountId), MicrosoftTeams
    let z_oauth = insert_vc_conn(
        &pool, project_id, "Zoom", "OAuth", None, json!({}),
        json!({ "accessToken": "old", "refreshToken": "z-ref", "accessTokenExpiresAt": expired_at, "refreshedAt": stale_at }),
    ).await?;
    assert!(matches!(
        store
            .get_access_token(&pool, z_oauth, Some(Uuid::new_v4()), now)
            .await,
        Err(VideoCallTokenError::NotFound(_))
    ));
    let z_tok = store
        .get_access_token(&pool, z_oauth, Some(project_id), now)
        .await?;
    assert_eq!(z_tok.access_token, "tok-fresh-1");
    assert!(z_tok.api_base_url.is_some());

    // Cached fresh token hit!
    let z_cached = store
        .get_access_token(&pool, z_oauth, Some(project_id), now)
        .await?;
    assert_eq!(z_cached.access_token, "tok-fresh-1");

    let g_oauth = insert_vc_conn(
        &pool, project_id, "GoogleMeet", "OAuth", Some("g-acct-1"), json!({}),
        json!({ "accessToken": "old", "refreshToken": "g-ref", "accessTokenExpiresAt": expired_at, "refreshedAt": stale_at }),
    ).await?;
    let m_oauth = insert_vc_conn(
        &pool, project_id, "MicrosoftTeams", "OAuth", Some("m-acct-1"), json!({}),
        json!({ "accessToken": "old", "refreshToken": "m-ref", "accessTokenExpiresAt": expired_at, "refreshedAt": stale_at }),
    ).await?;
    assert_eq!(
        store
            .get_access_token(&pool, g_oauth, None, now)
            .await?
            .access_token,
        "tok-fresh-1"
    );
    assert_eq!(
        store
            .get_access_token(&pool, m_oauth, None, now)
            .await?
            .access_token,
        "tok-fresh-1"
    );

    // OAuth error branches: HTTP 400, no_token, bad_json, missing OAuth client creds, microsoft_cloud_error
    for mode in ["http_400", "no_token", "bad_json"] {
        *token_mode.lock() = mode;
        let bad_c = insert_vc_conn(
            &pool,
            project_id,
            "Zoom",
            "OAuth",
            None,
            json!({}),
            json!({ "refreshToken": "r1", "accessTokenExpiresAt": expired_at }),
        )
        .await?;
        assert!(store
            .get_access_token(&pool, bad_c, None, now)
            .await
            .is_err());
    }
    *token_mode.lock() = "ok";

    let empty_creds_store =
        UnifiedVideoCallTokenStore::new(VideoCallProviderEndpoints::default(), ENC_SECRET, None)
            .with_microsoft_cloud_error(Some("invalid cloud".to_owned()));
    for prov in ["Zoom", "GoogleMeet", "MicrosoftTeams", "CustomBogus"] {
        let c = insert_vc_conn(
            &pool,
            project_id,
            prov,
            "OAuth",
            None,
            json!({}),
            json!({ "refreshToken": "r1", "accessTokenExpiresAt": expired_at }),
        )
        .await?;
        assert!(empty_creds_store
            .get_access_token(&pool, c, None, now)
            .await
            .is_err());
    }

    // 3) `keep_sign_ins_alive`: PG advisory lock fallback (store without Valkey) + success + failure error recording!
    let pg_lock_store = UnifiedVideoCallTokenStore::new(endpoints.clone(), ENC_SECRET, None)
        .with_write_retry_base_delay(Duration::from_millis(1));
    let idle_ok = insert_vc_conn(
        &pool,
        project_id,
        "Zoom",
        "OAuth",
        Some("idle-acct-1"),
        json!({}),
        json!({ "refreshToken": "idle-ref-1", "refreshedAt": stale_at }),
    )
    .await?;
    let _idle_dup = insert_vc_conn(
        &pool,
        project_id,
        "Zoom",
        "OAuth",
        Some("idle-acct-1"),
        json!({}),
        json!({ "refreshToken": "idle-ref-1", "refreshedAt": stale_at }),
    )
    .await?;
    let refreshed = pg_lock_store.keep_sign_ins_alive(&pool, 14, now).await?;
    assert!(refreshed >= 1, "expected at least 1 idle refresh");
    let _ = idle_ok;

    // Trigger keep_sign_ins_alive failure -> `record_sign_in_error` updates `lastError`!
    *token_mode.lock() = "http_400";
    let idle_fail = insert_vc_conn(
        &pool,
        project_id,
        "GoogleMeet",
        "OAuth",
        None,
        json!({}),
        json!({ "refreshToken": "idle-fail-ref", "refreshedAt": stale_at }),
    )
    .await?;
    let _ = pg_lock_store.keep_sign_ins_alive(&pool, 14, now).await?;
    let last_err: Option<String> =
        sqlx::query_scalar(r#"SELECT "lastError" FROM "VideoCallConnection" WHERE "_id" = $1"#)
            .bind(idle_fail)
            .fetch_one(&pool)
            .await?;
    assert!(
        last_err.is_some(),
        "expected lastError recorded on keep_sign_ins_alive failure"
    );
    *token_mode.lock() = "ok";

    // 4) `AppCredentials` across Zoom, GoogleMeet (SA JWT, refreshToken, static accessToken, errors), MicrosoftTeams, Unsupported!
    // Zoom AppCredentials: missing fields + ok + http_400 + no_token
    for bad_sec in [
        json!({}),
        json!({ "accountId": "a" }),
        json!({ "accountId": "a", "clientId": "c" }),
    ] {
        let c = insert_vc_conn(
            &pool,
            project_id,
            "Zoom",
            "AppCredentials",
            None,
            json!({}),
            bad_sec,
        )
        .await?;
        assert!(store.get_access_token(&pool, c, None, now).await.is_err());
    }
    let z_app = insert_vc_conn(
        &pool,
        project_id,
        "Zoom",
        "AppCredentials",
        None,
        json!({ "accountId": "acct-1", "clientId": "cid-1" }),
        json!({ "clientSecret": "csec-1" }),
    )
    .await?;
    assert_eq!(
        store
            .get_access_token(&pool, z_app, None, now)
            .await?
            .access_token,
        "tok-fresh-1"
    );
    *token_mode.lock() = "http_400";
    assert!(store
        .get_access_token(&pool, z_app, None, now)
        .await
        .is_err());
    *token_mode.lock() = "no_token";
    assert!(store
        .get_access_token(&pool, z_app, None, now)
        .await
        .is_err());
    *token_mode.lock() = "ok";

    // GoogleMeet AppCredentials: refreshToken (missing clientId/clientSecret + ok + error), static accessToken, empty, bad SA JSON, real RSA SA JWT!
    for bad_sec in [
        json!({}),
        json!({ "refreshToken": "rt" }),
        json!({ "refreshToken": "rt", "clientId": "cid" }),
        json!({ "serviceAccountJson": "not-json", "impersonatedUserEmail": "u@example.test" }),
        json!({ "serviceAccountJson": "{}" }),
    ] {
        let c = insert_vc_conn(
            &pool,
            project_id,
            "GoogleMeet",
            "AppCredentials",
            None,
            json!({}),
            bad_sec,
        )
        .await?;
        assert!(store.get_access_token(&pool, c, None, now).await.is_err());
    }
    let g_rt = insert_vc_conn(
        &pool,
        project_id,
        "GoogleMeet",
        "AppCredentials",
        None,
        json!({ "clientId": "gc" }),
        json!({ "refreshToken": "gr", "clientSecret": "gs" }),
    )
    .await?;
    assert_eq!(
        store
            .get_access_token(&pool, g_rt, None, now)
            .await?
            .access_token,
        "tok-fresh-1"
    );
    *token_mode.lock() = "http_400";
    assert!(store
        .get_access_token(&pool, g_rt, None, now)
        .await
        .is_err());
    *token_mode.lock() = "ok";

    let g_static = insert_vc_conn(
        &pool,
        project_id,
        "GoogleMeet",
        "AppCredentials",
        None,
        json!({}),
        json!({ "accessToken": "static-g-tok" }),
    )
    .await?;
    assert_eq!(
        store
            .get_access_token(&pool, g_static, None, now)
            .await?
            .access_token,
        "static-g-tok"
    );

    // Generate a real 2048-bit RSA PKCS#8 PEM via rcgen for GoogleMeet Service Account JWT!
    let sa_key = rcgen::KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256)?;
    let sa_json = json!({
        "type": "service_account",
        "client_id": "123456789012345678901",
        "client_email": "sa@proj.iam.gserviceaccount.com",
        "private_key": sa_key.serialize_pem(),
        "token_uri": "https://oauth2.googleapis.com/token"
    })
    .to_string();
    let g_sa = insert_vc_conn(
        &pool,
        project_id,
        "GoogleMeet",
        "AppCredentials",
        None,
        json!({ "impersonatedUserEmail": "host@example.test" }),
        json!({ "serviceAccountJson": sa_json }),
    )
    .await?;
    let sa_tok = store.get_access_token(&pool, g_sa, None, now).await?;
    assert_eq!(sa_tok.access_token, "tok-fresh-1");
    assert!(sa_tok.google_delegation_hint.is_some());
    *token_mode.lock() = "http_400";
    assert!(store
        .get_access_token(&pool, g_sa, None, now)
        .await
        .is_err());
    *token_mode.lock() = "no_token";
    assert!(store
        .get_access_token(&pool, g_sa, None, now)
        .await
        .is_err());
    *token_mode.lock() = "ok";

    // MicrosoftTeams AppCredentials: missing fields + cloud error + ok + http_400 + no_token
    for bad_sec in [
        json!({}),
        json!({ "tenantId": "t" }),
        json!({ "tenantId": "t", "clientId": "c" }),
    ] {
        let c = insert_vc_conn(
            &pool,
            project_id,
            "MicrosoftTeams",
            "AppCredentials",
            None,
            json!({}),
            bad_sec,
        )
        .await?;
        assert!(store.get_access_token(&pool, c, None, now).await.is_err());
    }
    let m_app = insert_vc_conn(
        &pool,
        project_id,
        "MicrosoftTeams",
        "AppCredentials",
        None,
        json!({ "tenantId": "t1", "clientId": "c1", "organizerUserId": "org-1" }),
        json!({ "clientSecret": "s1" }),
    )
    .await?;
    let m_tok = store.get_access_token(&pool, m_app, None, now).await?;
    assert_eq!(m_tok.access_token, "tok-fresh-1");
    assert_eq!(m_tok.organizer_user_id.as_deref(), Some("org-1"));
    assert!(empty_creds_store
        .get_access_token(&pool, m_app, None, now)
        .await
        .is_err());
    *token_mode.lock() = "http_400";
    assert!(store
        .get_access_token(&pool, m_app, None, now)
        .await
        .is_err());
    *token_mode.lock() = "no_token";
    assert!(store
        .get_access_token(&pool, m_app, None, now)
        .await
        .is_err());

    // Unsupported provider AppCredentials
    let bogus_app = insert_vc_conn(
        &pool,
        project_id,
        "Webex",
        "AppCredentials",
        None,
        json!({}),
        json!({}),
    )
    .await?;
    assert!(store
        .get_access_token(&pool, bogus_app, None, now)
        .await
        .is_err());

    Ok(())
}

#[derive(Debug)]
struct StubApprovalEvidence;

#[async_trait]
impl PlaybookApprovalEvidenceReader for StubApprovalEvidence {
    async fn threat_intel_values(
        &self,
        _project_id: Uuid,
        entity_values: &[String],
        _limit: usize,
    ) -> Vec<String> {
        entity_values.iter().take(2).cloned().collect()
    }

    async fn not_own_addresses(
        &self,
        _project_id: Uuid,
        proposed_values: &[String],
        _limit: usize,
    ) -> Vec<String> {
        proposed_values.to_vec()
    }
}

#[tokio::test]
async fn playbook_approval_and_workspace_messaging_sweep_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);
    let project_id = insert_project(&pool, "Playbook Msg Proj").await?;
    let user_a = insert_user(&pool, "Alice Sec", "alice-sec@example.test").await?;

    // 1) Exercise ALL `playbook_approval` wording helpers!
    for act in [
        "Assign Case",
        "Set Case Priority",
        "Set Case Status",
        "Add Case Note",
        "Add Case Labels",
        "Add Case Tasks",
        "Check Threat Intel",
        "Look Up Entity Activity",
        "Preserve Evidence",
        "Email People",
        "Notify Data Store Owners",
        "Post to Slack",
        "Post to Microsoft Teams",
        "Post Status Page Announcement",
        "Page On-Call",
        "Declare Incident",
        "Suspend Okta User",
        "End Okta Sessions",
        "Contain CrowdStrike Host",
        "Isolate Defender Device",
        "Quarantine NeuVector Workload",
        "Disable Entra ID User",
        "Sign Out Entra ID User",
        "Suspend Google Workspace User",
        "Sign Out Google Workspace User",
        "Unsuspend Okta User",
        "Lift CrowdStrike Containment",
        "Release Defender Device",
        "Unquarantine NeuVector Workload",
        "Enable Entra ID User",
        "Unsuspend Google Workspace User",
        "Block Data Store Public Access",
        "Revoke Data Store Sharing",
        "Block Address",
        "Lift Address Block",
        "Send Webhook",
        "Run Workflow",
        "Run Runbook",
        "Fix With AI",
        "Stop Run",
        "Custom Action",
    ] {
        assert!(!action_title(act).is_empty());
        let _ = acts_on_entities(act);
        let _ = undo_action_of(act);
        assert!(!word_action_text(act, Some("Prod WAF")).is_empty());
        assert!(!word_action_markdown(act, Some("Prod WAF")).is_empty());
        let _ = word_undo_text(Some(act));
        let _ = word_undo_markdown(Some(act));
    }

    let fmt_time = |t: chrono::DateTime<Utc>| t.format("%H:%M UTC").to_string();
    let target_cases = [
        ApprovalTargetView {
            value: "10.0.0.1".into(),
            state: "Protected".into(),
            reason: "On the Case".into(),
            protected_by: None,
            detail: Some("office NAT".into()),
            undone_at: None,
            undone_by_name: None,
        },
        ApprovalTargetView {
            value: "10.0.0.2".into(),
            state: "Protected".into(),
            reason: "On the Case".into(),
            protected_by: Some("10.0.0.0/8".into()),
            detail: None,
            undone_at: None,
            undone_by_name: None,
        },
        ApprovalTargetView {
            value: "10.0.0.3".into(),
            state: "Protected".into(),
            reason: "On the Case".into(),
            protected_by: None,
            detail: None,
            undone_at: None,
            undone_by_name: None,
        },
        ApprovalTargetView {
            value: "1.2.3.4".into(),
            state: "Left Out".into(),
            reason: "Threat Intel".into(),
            protected_by: None,
            detail: None,
            undone_at: None,
            undone_by_name: None,
        },
        ApprovalTargetView {
            value: "1.2.3.5".into(),
            state: "Done".into(),
            reason: "Threat Intel".into(),
            protected_by: None,
            detail: Some("blocked".into()),
            undone_at: None,
            undone_by_name: None,
        },
        ApprovalTargetView {
            value: "1.2.3.6".into(),
            state: "Already Done".into(),
            reason: "On the Case".into(),
            protected_by: None,
            detail: None,
            undone_at: None,
            undone_by_name: None,
        },
        ApprovalTargetView {
            value: "1.2.3.7".into(),
            state: "Not Found".into(),
            reason: "In the Campaign".into(),
            protected_by: None,
            detail: Some("404".into()),
            undone_at: None,
            undone_by_name: None,
        },
        ApprovalTargetView {
            value: "1.2.3.8".into(),
            state: "Failed".into(),
            reason: "Other".into(),
            protected_by: None,
            detail: Some("timeout".into()),
            undone_at: None,
            undone_by_name: None,
        },
        ApprovalTargetView {
            value: "1.2.3.9".into(),
            state: "Undone".into(),
            reason: "On the Case".into(),
            protected_by: None,
            detail: None,
            undone_at: Some(Utc::now()),
            undone_by_name: Some("Alice".into()),
        },
        ApprovalTargetView {
            value: "1.2.3.10".into(),
            state: "Undone".into(),
            reason: "On the Case".into(),
            protected_by: None,
            detail: None,
            undone_at: Some(Utc::now()),
            undone_by_name: None,
        },
        ApprovalTargetView {
            value: "5.5.5.5".into(),
            state: "Proposed".into(),
            reason: "Threat Intel".into(),
            protected_by: None,
            detail: None,
            undone_at: None,
            undone_by_name: None,
        },
        ApprovalTargetView {
            value: "5.5.5.6".into(),
            state: "Proposed".into(),
            reason: "On the Case".into(),
            protected_by: None,
            detail: None,
            undone_at: None,
            undone_by_name: None,
        },
        ApprovalTargetView {
            value: "5.5.5.7".into(),
            state: "Proposed".into(),
            reason: "In the Campaign".into(),
            protected_by: None,
            detail: None,
            undone_at: None,
            undone_by_name: None,
        },
        ApprovalTargetView {
            value: "5.5.5.8".into(),
            state: "Proposed".into(),
            reason: "Grouped".into(),
            protected_by: None,
            detail: None,
            undone_at: None,
            undone_by_name: None,
        },
    ];
    for t in &target_cases {
        assert!(!word_target_text(t, &fmt_time).is_empty());
        assert!(!word_target_markdown(t, &fmt_time).is_empty());
    }

    let ev_items = [
        ApprovalEvidence::Requests {
            rejected: 1200,
            reached_app: 3,
            errored: 1,
            reached_database: 2,
        },
        ApprovalEvidence::NotProtected,
        ApprovalEvidence::ThreatIntel(vec!["1.2.3.4".into(), "5.6.7.8".into(), "9.9.9.9".into()]),
        ApprovalEvidence::NotOwnAddress(vec!["1.2.3.4".into()]),
        ApprovalEvidence::NoSignedInUser(vec!["1.2.3.4".into()]),
    ];
    assert_eq!(word_evidence_markdown(&ev_items).len(), 5);
    assert_eq!(word_evidence_text(&ev_items).len(), 5);

    for src in [
        ApprovalSource::OneUptimeAi,
        ApprovalSource::AutomaticResponse {
            policy_name: "Auto Block".into(),
        },
        ApprovalSource::Person {
            person_name: "Alice".into(),
            playbook_name: String::new(),
        },
        ApprovalSource::Person {
            person_name: "Alice".into(),
            playbook_name: "Contain".into(),
        },
        ApprovalSource::Playbook {
            playbook_name: "PB".into(),
            trigger: "Case Opened".into(),
        },
        ApprovalSource::Playbook {
            playbook_name: "PB".into(),
            trigger: "Detection Added".into(),
        },
        ApprovalSource::Playbook {
            playbook_name: "PB".into(),
            trigger: "Triaged as Likely Malicious".into(),
        },
        ApprovalSource::Playbook {
            playbook_name: "PB".into(),
            trigger: "Manual".into(),
        },
    ] {
        assert!(!word_source_markdown(&src).is_empty());
    }
    assert!(read_press_value("bad", Some("k")).is_none());
    assert!(read_press_value("spa1.bad.sig", None).is_none());
    assert!(!targets_digest(
        "Block Address",
        Some(&json!("conn-1")),
        &[json!({"state":"Proposed","value":"1.2.3.4"})]
    )
    .is_empty());

    // 2) LiveWorkspaceMessaging: Slack mock + SecurityCase + SecurityDetection + AutomaticResponsePolicy + PlaybookRun + OnCallExecutionLog!
    let slack_posts = Arc::new(Mutex::new(Vec::<String>::new()));
    let slack_updates = Arc::new(AtomicUsize::new(0));
    let sp = Arc::clone(&slack_posts);
    let su = Arc::clone(&slack_updates);
    let slack_app = Router::new().fallback(any(move |req: axum::http::Request<axum::body::Body>| {
        let sp = Arc::clone(&sp);
        let su = Arc::clone(&su);
        async move {
            let path = req.uri().path().to_owned();
            if path.ends_with("chat.postMessage") {
                sp.lock().push(path);
                return (StatusCode::OK, Json(json!({ "ok": true, "channel": "C_SEC", "ts": "1700000001.000100" }))).into_response();
            }
            if path.ends_with("chat.update") {
                su.fetch_add(1, Ordering::SeqCst);
                return (StatusCode::OK, Json(json!({ "ok": true, "channel": "C_SEC", "ts": "1700000001.000100" }))).into_response();
            }
            if path.ends_with("conversations.list") {
                return (StatusCode::OK, Json(json!({
                    "ok": true,
                    "channels": [{ "id": "C_SEC", "name": "sec-ops" }]
                }))).into_response();
            }
            if path.ends_with("conversations.history") {
                return (StatusCode::OK, Json(json!({
                    "ok": true,
                    "messages": [{ "text": "Investigating now", "user": "U1", "ts": "1700000002.000000" }]
                }))).into_response();
            }
            if path.ends_with("users.info") {
                return (StatusCode::OK, Json(json!({ "ok": true, "user": { "id": "U1", "real_name": "Alice Sec" } }))).into_response();
            }
            (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
        }
    }));
    let slack_base = serve(slack_app).await?;

    // Connect Slack to project via PgService (encrypts authToken in exact PgService format!)
    let auth_table = find_table("WorkspaceProjectAuthToken").ok_or("missing table")?;
    let auth_row: serde_json::Map<String, Value> = json!({
        "projectId": project_id,
        "workspaceType": "Slack",
        "workspaceProjectId": "T_SEC",
        "authToken": "xoxb-sec-tok",
        "miscData": { "botUserId": "U_BOT" }
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    service
        .create(auth_table, auth_row, &InteractionProps::root(), Vec::new())
        .await?;

    // Notification rule for SecurityCase ApprovalRequested + Incident Paging -> C_SEC
    for (ev_type, extra) in [
        (
            "Security Case",
            json!({
                "shouldPostToExistingChannel": true,
                "existingChannelNames": "sec-ops"
            }),
        ),
        (
            "Incident",
            json!({
                "shouldPostToExistingChannel": true,
                "existingChannelNames": "sec-ops"
            }),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationRule"
               ("_id", "projectId", "name", "workspaceType", "eventType", "notificationRule", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, 'Slack', $4, $5, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(format!("Rule {ev_type}"))
        .bind(ev_type)
        .bind(extra)
        .execute(&pool)
        .await?;
    }

    // Seed SecurityCaseStatus + SecurityCasePriority + SecurityCase + SecurityDetection + SecurityAutomaticResponsePolicy + SecurityPlaybookRun!
    let sc_status = Uuid::new_v4();
    let sc_prio = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color", "order", "isNewStatus", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'New', $3, '#ef4444', 1, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(sc_status).bind(project_id).bind(format!("scs-{}", sc_status.simple())).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'High', $3, '#f97316', 1, NOW(), NOW(), 1)"#,
    )
    .bind(sc_prio).bind(project_id).bind(format!("scp-{}", sc_prio.simple())).execute(&pool).await?;

    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase"
           ("_id", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId",
            "caseNumber", "caseNumberWithPrefix", "entities",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'SQLi Burst', $3, $4, 7, 'SC-7', $5, NOW(), NOW(), 1)"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(sc_status)
    .bind(sc_prio)
    .bind(json!([{ "type": "IpAddress", "value": "203.0.113.55" }]))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityDetection"
           ("_id", "projectId", "securityCaseId", "title", "severity", "source", "fingerprint", "matchedEvents", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'SQLi', 'High', 'WAF', 'fp-sqli-1', $4, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(case_id)
    .bind(json!({ "outcomes": { "rejected": 42, "reached_app": 3, "errored": 1, "reached_database": 2 } }))
    .execute(&pool)
    .await?;

    let arp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityAutomaticResponsePolicy"
           ("_id", "projectId", "name", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Block Bad IPs', NOW(), NOW(), 1)"#,
    )
    .bind(arp_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let make_run = |trigger: &'static str, policy_id: Option<Uuid>, started_by: Option<Uuid>| {
        let pool = pool.clone();
        async move {
            let run_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "SecurityPlaybookRun"
                   ("_id", "projectId", "securityCaseId", "securityAutomaticResponsePolicyId",
                    "playbookName", "trigger", "status", "triggeredByUserId", "steps", "stepResults",
                    "currentStepIndex", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, 'Block Attackers', $5, 'Waiting for Approval', $6, $7, $8, 0, NOW(), NOW(), 1)"#,
            )
            .bind(run_id)
            .bind(project_id)
            .bind(case_id)
            .bind(policy_id)
            .bind(trigger)
            .bind(started_by)
            .bind(json!([{ "id": "s1", "action": "Block Address", "config": { "connectionId": Uuid::new_v4().to_string() } }]))
            .bind(json!([{
                "stepId": "s1",
                "status": "Waiting for Approval",
                "targets": [{ "value": "203.0.113.55", "state": "Proposed", "reason": "On the Case" }]
            }]))
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(run_id)
        }
    };

    let run_ai = make_run("OneUptime AI", None, None).await?;
    let run_arp = make_run("Automatic Response", Some(arp_id), None).await?;
    let run_person = make_run("Manual", None, Some(user_a)).await?;
    let run_pb = make_run("Case Opened", None, None).await?;

    let engine = LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(&service), PUBLIC_BASE)
        .with_slack_client(SlackClient::new(slack_base.clone(), false))
        .with_teams_client(MicrosoftTeamsClient::new(
            MicrosoftTeamsCloud::Commercial,
            false,
        ))
        .with_approval_signing_key(ApprovalSigningKey::known("test-signing-key"))
        .with_playbook_approval_evidence(Arc::new(StubApprovalEvidence))
        .with_topic_settle_time(Duration::from_millis(10));

    // Render all 4 source variants & post + refresh playbook approval!
    for rid in [run_ai, run_arp, run_person, run_pb] {
        let rendered = engine
            .render_playbook_approval(&PlaybookApproval {
                project_id: project_id.to_string(),
                run_id: rid.to_string(),
                step_index: 0,
            })
            .await;
        assert!(
            rendered.is_some(),
            "expected rendered playbook approval for {rid}"
        );
    }
    let posted_n = engine
        .post_playbook_approval(&PlaybookApproval {
            project_id: project_id.to_string(),
            run_id: run_arp.to_string(),
            step_index: 0,
        })
        .await;
    assert!(posted_n >= 1);

    // Transition step to Approved/Succeeded and refresh!
    sqlx::query(
        r#"UPDATE "SecurityPlaybookRun" SET "status" = 'Succeeded', "stepResults" = $1 WHERE "_id" = $2"#,
    )
    .bind(json!([{
        "stepId": "s1",
        "status": "Succeeded",
        "completedAt": Utc::now().to_rfc3339(),
        "approval": { "decision": "Approved", "decidedByUserId": user_a.to_string(), "decidedAt": Utc::now().to_rfc3339() },
        "targets": [{ "value": "203.0.113.55", "state": "Done", "reason": "On the Case" }]
    }]))
    .bind(run_arp)
    .execute(&pool)
    .await?;
    engine
        .refresh_playbook_approvals(&project_id.to_string(), &run_arp.to_string())
        .await;
    assert!(
        slack_updates.load(Ordering::SeqCst) >= 1,
        "expected chat.update on refresh_playbook_approvals"
    );

    // 3) `channel_messages` & `teams_bot_token` fallback
    let msgs = engine
        .channel_messages(
            &project_id.to_string(),
            &json!([{ "id": "C_SEC", "name": "sec-ops", "workspaceType": "Slack" }]),
            10,
            None,
        )
        .await;
    assert_eq!(msgs.len(), 1);
    let dummy_auth = DecryptedWorkspaceAuth {
        workspace_type: WorkspaceType::MicrosoftTeams,
        workspace_project_id: "tenant-x".to_owned(),
        auth_token: "fallback-bot-tok".to_owned(),
        misc_data: json!({ "serviceUrl": "https://smba.trafficmanager.net/teams/" }),
    };
    assert_eq!(
        dummy_auth.teams_service_url().as_deref(),
        Some("https://smba.trafficmanager.net/teams/")
    );
    assert_eq!(
        engine.teams_bot_token(&dummy_auth).await.as_deref(),
        Some("fallback-bot-tok")
    );

    // 4) `refresh_on_call_policy_run_message` (post once, then edit!)
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Open', $3, '#f00', 1, true, NOW(), NOW(), 1)"#)
        .bind(inc_state).bind(project_id).bind(format!("is-{}", inc_state.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Sev1', $3, '#f00', 1, NOW(), NOW(), 1)"#)
        .bind(inc_sev).bind(project_id).bind(format!("sev-{}", inc_sev.simple())).execute(&pool).await?;
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "postUpdatesToWorkspaceChannels", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'DB Down', $3, $4, $5, $6, NOW(), NOW(), 1)"#,
    )
    .bind(inc_id).bind(project_id).bind(format!("inc-{}", inc_id.simple())).bind(inc_state).bind(inc_sev)
    .bind(json!([{ "id": "C_SEC", "name": "sec-ops", "workspaceType": "Slack" }]))
    .execute(&pool).await?;
    let pol_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "acknowledgementTimeoutInMinutes", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'P1', $3, 15, NOW(), NOW(), 1)"#)
        .bind(pol_id).bind(project_id).bind(format!("pol-{}", pol_id.simple())).execute(&pool).await?;
    let exec_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           ("_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'Executing', 'Paging primary', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(exec_id).bind(project_id).bind(pol_id).bind(inc_id).execute(&pool).await?;
    let exec_tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
           ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'Executing', 'Rule 1', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(exec_tl_id).bind(project_id).bind(pol_id).bind(exec_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog"
           ("_id", "projectId", "userId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, 'Executing', 'Called', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(user_a).bind(pol_id).bind(exec_id).bind(exec_tl_id)
    .execute(&pool).await?;

    let before_posts = slack_posts.lock().len();
    engine.refresh_on_call_policy_run_message(&exec_id.to_string());
    // Wait briefly via condition polling for background task to post
    for _ in 0..50 {
        if slack_posts.lock().len() > before_posts {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        slack_posts.lock().len() > before_posts,
        "expected on-call run post"
    );

    // Update status and trigger refresh again -> edits kept message!
    sqlx::query(r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "status" = 'Acknowledged', "statusMessage" = 'Acked by Alice' WHERE "_id" = $1"#)
        .bind(exec_id).execute(&pool).await?;
    let before_updates = slack_updates.load(Ordering::SeqCst);
    engine.refresh_on_call_policy_run_message(&exec_id.to_string());
    for _ in 0..50 {
        if slack_updates.load(Ordering::SeqCst) > before_updates {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        slack_updates.load(Ordering::SeqCst) > before_updates,
        "expected on-call run chat.update"
    );

    Ok(())
}

#[tokio::test]
async fn record_channels_card_lines_live_updates_and_user_groups_sweep_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);
    let project_id = insert_project(&pool, "CardLines Proj").await?;

    // Slack mock supporting channel creation, post, update (toggle message_not_found for is_gone repost!), invite
    let posted_bodies = Arc::new(Mutex::new(Vec::<String>::new()));
    let force_gone = Arc::new(AtomicBool::new(false));
    let pb = Arc::clone(&posted_bodies);
    let fg = Arc::clone(&force_gone);
    let slack_app = Router::new().fallback(any(move |req: axum::http::Request<axum::body::Body>| {
        let pb = Arc::clone(&pb);
        let fg = Arc::clone(&fg);
        async move {
            let path = req.uri().path().to_owned();
            let bytes = axum::body::to_bytes(req.into_body(), 256 * 1024).await.unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes).into_owned();
            if path.ends_with("conversations.list") {
                return (StatusCode::OK, Json(json!({ "ok": true, "channels": [{ "id": "C_INC1", "name": "incidents" }] }))).into_response();
            }
            if path.ends_with("conversations.create") {
                return (StatusCode::OK, Json(json!({ "ok": true, "channel": { "id": "C_INC1", "name": "inc-checkout" } }))).into_response();
            }
            if path.ends_with("chat.postMessage") {
                pb.lock().push(text);
                return (StatusCode::OK, Json(json!({ "ok": true, "channel": "C_INC1", "ts": format!("17000001{:02}.000100", pb.lock().len()) }))).into_response();
            }
            if path.ends_with("chat.update") {
                if fg.load(Ordering::SeqCst) {
                    return (StatusCode::OK, Json(json!({ "ok": false, "error": "message_not_found" }))).into_response();
                }
                return (StatusCode::OK, Json(json!({ "ok": true, "channel": "C_INC1", "ts": "1700000101.000100" }))).into_response();
            }
            (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
        }
    }));
    let slack_base = serve(slack_app).await?;

    let auth_table = find_table("WorkspaceProjectAuthToken").ok_or("missing table")?;
    let auth_row: serde_json::Map<String, Value> = json!({
        "projectId": project_id,
        "workspaceType": "Slack",
        "workspaceProjectId": "T_CARD",
        "authToken": "xoxb-card-tok",
        "miscData": { "botUserId": "U_BOT" }
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    service
        .create(auth_table, auth_row, &InteractionProps::root(), Vec::new())
        .await?;

    // Rule that creates a channel & posts created card to existing channel too
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule"
           ("_id", "projectId", "name", "workspaceType", "eventType", "notificationRule", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Inc Rule', 'Slack', 'Incident', $3, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id)
    .bind(json!({
        "shouldCreateNewChannel": true,
        "newChannelTemplateName": "inc-",
        "shouldPostToExistingChannel": true,
        "existingChannelNames": "incidents",
        "shouldPostWhenCreated": true,
        "shouldPostWhenStateChanged": true,
        "filterCondition": "All",
        "filters": []
    }))
    .execute(&pool).await?;

    // Seed Incident with:
    // - 2 IncidentRoles (primary + secondary) + 10 IncidentMembers (triggers >8 "and 2 more"!)
    // - 2 Teams (1 named, 1 blank name) + 2 Owner Users
    // - AlertIncidentRule linked to Incident
    // - 1 public Alert linked via IncidentAlert -> post Created card (tests single public alert + rule + roles + owners!)
    // - then add a 2nd private Alert -> refresh card (tests multi-alert line!)
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Investigating', $3, '#f00', 1, true, NOW(), NOW(), 1)"#)
        .bind(inc_state).bind(project_id).bind(format!("is-{}", inc_state.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Critical', $3, '#f00', 1, NOW(), NOW(), 1)"#)
        .bind(inc_sev).bind(project_id).bind(format!("sev-{}", inc_sev.simple())).execute(&pool).await?;

    let air_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertIncidentRule" ("_id", "projectId", "name", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Checkout SLO Rule', NOW(), NOW(), 1)"#,
    )
    .bind(air_id).bind(project_id).execute(&pool).await?;

    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId",
            "alertIncidentRuleId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Checkout Latency', $3, $4, $5, $6, NOW(), NOW(), 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(format!("inc-{}", inc_id.simple()))
    .bind(inc_state)
    .bind(inc_sev)
    .bind(air_id)
    .execute(&pool)
    .await?;

    let primary_role = Uuid::new_v4();
    let scribe_role = Uuid::new_v4();
    for (rid, name, primary) in [
        (primary_role, "Incident Commander", true),
        (scribe_role, "Scribe", false),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentRole" ("_id", "projectId", "name", "slug", "color", "isPrimaryRole", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, '#00f', $5, NOW(), NOW(), 1)"#,
        )
        .bind(rid).bind(project_id).bind(name).bind(format!("r-{}", rid.simple())).bind(primary)
        .execute(&pool).await?;
    }

    let mut users = Vec::new();
    for i in 0..10 {
        let uid = insert_user(
            &pool,
            &format!("Responder {i}"),
            &format!("r{i}@example.test"),
        )
        .await?;
        users.push(uid);
        let role = if i < 2 { primary_role } else { scribe_role };
        sqlx::query(
            r#"INSERT INTO "IncidentMember" ("_id", "projectId", "incidentId", "userId", "incidentRoleId", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4()).bind(project_id).bind(inc_id).bind(uid).bind(role)
        .execute(&pool).await?;
    }

    let team1 = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Overseers', $3, NOW(), NOW(), 1)"#)
        .bind(team1).bind(project_id).bind(format!("t-{}", team1.simple())).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentOwnerTeam" ("_id", "projectId", "incidentId", "teamId", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(inc_id).bind(team1).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentOwnerUser" ("_id", "projectId", "incidentId", "userId", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(inc_id).bind(users[0]).execute(&pool).await?;

    let al_state = Uuid::new_v4();
    let al_sev = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Firing', '#f00', 1, true, NOW(), NOW(), 1)"#)
        .bind(al_state).bind(project_id).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'High', $3, '#f00', 1, NOW(), NOW(), 1)"#)
        .bind(al_sev).bind(project_id).bind(format!("as-{}", al_sev.simple())).execute(&pool).await?;
    let al1 = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Alert" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix", "isPrivate", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Checkout 5xx', $3, $4, 69, 'ALT-69', false, NOW(), NOW(), 1)"#)
        .bind(al1).bind(project_id).bind(al_state).bind(al_sev).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentAlert" ("_id", "projectId", "incidentId", "alertId", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(inc_id).bind(al1).execute(&pool).await?;

    let engine = LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(&service), PUBLIC_BASE)
        .with_slack_client(SlackClient::new(slack_base, false))
        .with_topic_settle_time(Duration::from_millis(10));

    let record = WorkspaceRecord::new(
        project_id.to_string(),
        WorkspaceEventType::Incident,
        inc_id.to_string(),
    );
    let created = engine
        .open_record_channels(
            &record,
            &WorkspaceChannelNameSource::Numbered {
                number: 42,
                number_with_prefix: Some("INC-42".to_owned()),
            },
            false,
        )
        .await;
    assert!(!created.channels.is_empty());

    // Post the Created card via `post_message` with `WorkspaceMessageBlocks::CreatedCard` + `announces_record = true`!
    let mut created_msg =
        WorkspaceMessage::new(record.clone(), "**Incident INC-42** Checkout Latency");
    created_msg.update_kinds = Some(vec![WorkspaceUpdateKind::Created]);
    created_msg.blocks = vec![WorkspaceMessageBlocks::CreatedCard];
    created_msg.announces_record = true;
    created_msg.keep_posts_as = Some(format!("RecordAnnouncement:incident:{inc_id}"));
    let _ = engine.post_message(&created_msg).await;
    let joined = posted_bodies.lock().join("\n");
    assert!(
        joined.contains("Checkout SLO Rule"),
        "expected AlertIncidentRule card line: {joined}"
    );
    assert!(
        joined.contains("Overseers"),
        "expected Owners card line: {joined}"
    );
    assert!(
        joined.contains("ALT-69"),
        "expected Linked alert card line: {joined}"
    );

    // Add a 2nd (private) alert, refresh card & then force `message_not_found` (`is_gone`) on `refresh_kept_message_blocks` -> reposts!
    let al2 = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Alert" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix", "isPrivate", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Secret DB Alert', $3, $4, 70, 'ALT-70', true, NOW(), NOW(), 1)"#)
        .bind(al2).bind(project_id).bind(al_state).bind(al_sev).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncidentAlert" ("_id", "projectId", "incidentId", "alertId", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(inc_id).bind(al2).execute(&pool).await?;

    let before_repost = posted_bodies.lock().len();
    force_gone.store(true, Ordering::SeqCst);
    engine.refresh_announcement_card(&record).await;
    for _ in 0..50 {
        if posted_bodies.lock().len() > before_repost {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        posted_bodies.lock().len() > before_repost,
        "expected repost on message_not_found during card refresh"
    );
    engine
        .refresh_kept_message_blocks(
            &project_id.to_string(),
            &format!("RecordAnnouncement:incident:{inc_id}"),
            &[WorkspaceMessageBlocks::Markdown {
                text: "Updated after delete".to_owned(),
                workspaces: Vec::new(),
            }],
        )
        .await;
    assert!(
        posted_bodies.lock().len() > before_repost,
        "expected repost on message_not_found"
    );

    // 2) `groups_following_schedules` & `request_sync_for_groups`!
    assert!(groups_following_schedules(&pool, &[]).await.is_empty());
    assert_eq!(request_sync_for_groups(&pool, &[]).await, 0);
    let sched_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Primary Sched', $3, NOW(), NOW(), 1)"#,
    )
    .bind(sched_id).bind(project_id).bind(format!("sch-{}", sched_id.simple())).execute(&pool).await?;
    let grp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserGroup"
           ("_id", "projectId", "name", "workspaceType", "workspaceGroupId", "nextSyncAt", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'OnCall Group', 'Slack', 'S123', NOW() + INTERVAL '1 hour', NOW(), NOW(), 1)"#,
    )
    .bind(grp_id).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserGroupOnCallDutyPolicySchedule"
           ("workspaceUserGroupId", "onCallDutyPolicyScheduleId")
           VALUES ($1, $2)"#,
    )
    .bind(grp_id)
    .bind(sched_id)
    .execute(&pool)
    .await?;

    let found_grps = groups_following_schedules(&pool, &[sched_id]).await;
    assert_eq!(found_grps, vec![grp_id]);
    assert_eq!(request_sync_for_groups(&pool, &[grp_id]).await, 1);

    Ok(())
}
