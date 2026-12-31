//! Live PostgreSQL, ClickHouse, and Valkey integration tests exercising
//! admin health routes, health actions, health history persistence/pruning,
//! self-monitoring, support bundle diagnostics, and finding checks (#16212).

use std::collections::BTreeMap;
use std::io::Read as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use flate2::read::GzDecoder;
use http_body_util::BodyExt as _;
use ou_admin::address_check::AddressCheckOptions;
use ou_admin::certificates::EncryptionSecrets;
use ou_admin::enterprise_license::{EnterpriseLicenseFacts, LicenseSource};
use ou_admin::extended_channels::{ExtendedChannelFacts, ExtendedChannelSource};
use ou_admin::global_probes_behind::{DevicePollCapacity, DevicePollCapacitySource};
use ou_admin::health_actions::{
    MigrationsRunner, ServerTestEmail, SessionConfirmation, SessionRefusal,
};
use ou_admin::health_catalogue::HealthFinding;
use ou_admin::health_findings::{HealthThresholds, PgInstallationHealthFindings};
use ou_admin::health_history::{self, HealthCheck};
use ou_admin::network_check::NetworkCheckOptions;
use ou_admin::network_targets::{NetworkCheckSettings, NetworkSettingsSource};
use ou_admin::postgres_health::{ExpectedSession, PostgresHealthSettings};
use ou_admin::process_registry::{
    process_config, ProcessIdentity, ProcessRegistry, ProcessRegistryKeys,
};
use ou_admin::scheduled_jobs::{ScheduledJobsRead, ScheduledJobsSource, ScheduledJobsUnread};
use ou_admin::server_setup::ServerSetupSource;
use ou_admin::status_health::{
    InstallationHealthFinding, InstallationHealthFindings, InstallationHealthLevel,
};
use ou_admin::support_bundle;
use ou_admin::update_available::{InstallationHealthUpdate, UpdateSource};
use ou_admin::workspace_apps::{WorkspaceAppFailureFact, WorkspaceAppSource};
use ou_admin::{
    build_admin_router, server_health_evaluator, AdminServices, AdminSettings, AdminState,
    HealthSettings,
};
use ou_base_api::{InMemoryAuthResolver, UserSessionClaims};
use ou_cache::{CacheBackend, CacheError, ValkeyCacheBackend};
use ou_config::setup::InstallKind;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::enterprise_features::{
    CommunityEditionFeatures, EnterpriseFeatures, FeatureUnavailable, COMMUNITY_EDITION_MESSAGE,
    LICENSE_REQUIRED_MESSAGE,
};
use ou_db_pg::ReplicaReads;
use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_runtime::testing::PrintedLog;
use ou_runtime::{build_runtime_router, RuntimeState};
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, WrongClusterKeyLimit,
};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::sync::Notify;
use tower::ServiceExt as _;
use url::Url;
use uuid::Uuid;

use crate::record_service::record_service;
use crate::support::{
    cluster_key, cluster_key_gate, manual_clock, seed_master_admin, NoRows, StandInDomains,
};

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

async fn fresh_pg(
) -> Result<Option<(ou_testkit::TestPgDatabase, PgPool)>, Box<dyn std::error::Error + Send + Sync>>
{
    match ou_db_pg::testing::fresh_pool().await {
        Ok(Some(pair)) => Ok(Some(pair)),
        Ok(None) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            Ok(None)
        }
        Ok(None) => Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into()),
        Err(_) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            Ok(None)
        }
        Err(err) => Err(err.into()),
    }
}

async fn connect_valkey(
) -> Result<Option<Arc<ValkeyCacheBackend>>, Box<dyn std::error::Error + Send + Sync>> {
    match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.is_empty() => Ok(Some(Arc::new(ValkeyCacheBackend::connect(&url).await?))),
        _ if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => Ok(None),
        _ => Err("OU_TEST_VALKEY_URL is required when OU_TEST_REQUIRE_SERVICES=1".into()),
    }
}

fn connect_clickhouse(
) -> Result<Option<Arc<ClickHouseClient>>, Box<dyn std::error::Error + Send + Sync>> {
    let raw_url = match std::env::var("OU_TEST_CLICKHOUSE_URL") {
        Ok(url) if !url.is_empty() => url,
        _ if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            return Ok(None);
        }
        _ => {
            return Err("OU_TEST_CLICKHOUSE_URL is required when OU_TEST_REQUIRE_SERVICES=1".into())
        }
    };
    let mut parsed = Url::parse(&raw_url)?;
    let username = if parsed.username().is_empty() {
        "default".to_string()
    } else {
        parsed.username().to_string()
    };
    let password = parsed.password().unwrap_or("").to_string();
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    let mut cfg = ClickHouseConfig::new(parsed.as_str());
    cfg.database = "default".to_string();
    cfg.username = username;
    cfg.password = password;
    cfg.request_timeout = Duration::from_secs(5);
    Ok(Some(Arc::new(ClickHouseClient::new(cfg)?)))
}

fn unreachable_clickhouse(
) -> Result<Arc<ClickHouseClient>, Box<dyn std::error::Error + Send + Sync>> {
    let mut cfg = ClickHouseConfig::new("http://127.0.0.1:1");
    cfg.database = "default".to_string();
    cfg.request_timeout = Duration::from_millis(200);
    Ok(Arc::new(ClickHouseClient::new(cfg)?))
}

fn isolated_process_keys() -> ProcessRegistryKeys {
    let id = Uuid::new_v4();
    ProcessRegistryKeys {
        views: format!("ou-admin-audit:{id}:views"),
        boots: format!("ou-admin-audit:{id}:boots"),
    }
}

pub(crate) fn state_with_pg(pool: PgPool, encryption: EncryptionSecrets) -> AdminState {
    let rl = Arc::new(InMemoryRateLimitStore::new());
    let cluster_key_auth = Arc::new(ClusterKeyAuthorization::new(
        Some(cluster_key()),
        "test-signing-key",
        Arc::new(WrongClusterKeyLimit::new(rl)),
        ClientIpResolver::new(1),
    ));
    AdminState::new(
        pool,
        AdminSettings {
            host: "admin.example.test".to_string(),
            encryption,
        },
        AdminServices {
            cluster_key: cluster_key_auth,
            rate_limit_store: None,
            client_ip: ClientIpResolver::new(1),
            installation_health: None,
        },
    )
    .with_process_registry_keys(isolated_process_keys())
}

fn state_without_pg() -> AdminState {
    AdminState::from_parts(
        Arc::new(NoRows),
        Arc::new(StandInDomains::default()),
        "admin.example.test",
        AdminServices {
            cluster_key: cluster_key_gate(),
            rate_limit_store: None,
            client_ip: ClientIpResolver::new(1),
            installation_health: None,
        },
        manual_clock().1,
    )
    .with_process_registry_keys(isolated_process_keys())
}

pub(crate) async fn req_json(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error + Send + Sync>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = match body {
        Some(val) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(val.to_string()))?,
        None => builder.body(Body::empty())?,
    };
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
    Ok((status, val))
}

#[derive(Debug)]
pub(crate) struct AllEnterpriseFeatures;

impl EnterpriseFeatures for AllEnterpriseFeatures {
    fn is_feature_active(&self, _feature: &str) -> bool {
        true
    }
    fn is_enterprise_edition(&self) -> bool {
        true
    }
}

pub(crate) struct StubSessionConfirmation {
    pub(crate) allow: AtomicBool,
}

#[async_trait]
impl SessionConfirmation for StubSessionConfirmation {
    async fn assert_confirmed(
        &self,
        _user_id: Option<&str>,
        _session_id: Option<&str>,
    ) -> Result<(), SessionRefusal> {
        if self.allow.load(Ordering::SeqCst) {
            Ok(())
        } else {
            let mut details = Map::new();
            details.insert("refusalCode".to_string(), json!("reauth-required"));
            Err(SessionRefusal {
                code: ExceptionCode::NotAuthorizedException,
                message: "Confirm your password before running this fix.".to_string(),
                details,
            })
        }
    }
}

struct StubTestEmail {
    answer: Value,
}

#[async_trait]
impl ServerTestEmail for StubTestEmail {
    async fn send_test_email(&self, to: &str) -> Result<Value, String> {
        let mut ans = self.answer.clone();
        if let Some(obj) = ans.as_object_mut() {
            obj.entry("to".to_string()).or_insert_with(|| json!(to));
        }
        Ok(ans)
    }
}

#[derive(Debug)]
struct StubScheduledJobs {
    fail: bool,
}

#[async_trait]
impl ScheduledJobsSource for StubScheduledJobs {
    async fn read(
        &self,
        now: chrono::DateTime<Utc>,
    ) -> Result<ScheduledJobsRead, ScheduledJobsUnread> {
        if self.fail {
            Err(ScheduledJobsUnread::RecordsUnreadable(
                "valkey down".to_string(),
            ))
        } else {
            Ok(ScheduledJobsRead {
                jobs: Vec::new(),
                records_since: now - ChronoDuration::hours(2),
            })
        }
    }
}

#[derive(Debug)]
struct StubUpdateSource;

#[async_trait]
impl UpdateSource for StubUpdateSource {
    async fn update(&self) -> Result<Option<InstallationHealthUpdate>, String> {
        Ok(None)
    }
}

#[derive(Debug)]
struct StubLicenseSource;

#[async_trait]
impl LicenseSource for StubLicenseSource {
    async fn license(&self) -> Option<EnterpriseLicenseFacts> {
        None
    }
}

#[derive(Debug)]
struct StubExtendedChannels;

#[async_trait]
impl ExtendedChannelSource for StubExtendedChannels {
    async fn channels(&self) -> Result<Vec<ExtendedChannelFacts>, String> {
        Ok(Vec::new())
    }
}

#[derive(Debug)]
struct StubWorkspaceApps;

#[async_trait]
impl WorkspaceAppSource for StubWorkspaceApps {
    async fn failures(&self) -> Result<Vec<WorkspaceAppFailureFact>, String> {
        Ok(Vec::new())
    }
}

#[derive(Debug)]
struct StubServerSetup;

#[async_trait]
impl ServerSetupSource for StubServerSetup {
    async fn checklist(&self) -> Result<Value, String> {
        Ok(json!({ "checks": [], "openRequired": 0, "isHiddenForReader": false }))
    }
}

struct StubDevicePollCapacity;

#[async_trait]
impl DevicePollCapacitySource for StubDevicePollCapacity {
    async fn capacity(&self, _probe_id: Uuid) -> Option<DevicePollCapacity> {
        Some(DevicePollCapacity {
            is_catching_up: false,
            device_count: 120,
            polls_per_minute: 30.0,
            polls_due_per_minute: 80.0,
            suggested_copies: Some(3),
            suggested_polls_at_once_each: Some(25),
        })
    }
}

#[derive(Debug)]
struct StubNetworkSettings {
    fail: bool,
}

#[async_trait]
impl NetworkSettingsSource for StubNetworkSettings {
    async fn read(&self) -> Result<NetworkCheckSettings, String> {
        if self.fail {
            Err("settings unavailable".to_string())
        } else {
            Ok(NetworkCheckSettings::default())
        }
    }
}

struct FailingCacheBackend;

#[async_trait]
impl CacheBackend for FailingCacheBackend {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("ECONNREFUSED valkey".to_string()))
    }
    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("ECONNREFUSED valkey".to_string()))
    }
    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("ECONNREFUSED valkey".to_string()))
    }
}

pub(crate) fn master_auth(
    user_id: Uuid,
    session_id: Option<&str>,
) -> Result<(Arc<InMemoryAuthResolver>, String), Box<dyn std::error::Error + Send + Sync>> {
    let resolver = Arc::new(InMemoryAuthResolver::new("admin-audit-jwt-secret"));
    let exp = Some((Utc::now() + ChronoDuration::hours(1)).timestamp());
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: session_id.map(str::to_string),
        is_master_admin: true,
        exp,
    })?;
    Ok((resolver, format!("Bearer {jwt}")))
}

#[tokio::test]
async fn admin_health_routes_and_state_builders_cover_connected_paths() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    let Some(ch) = connect_clickhouse()? else {
        return Ok(());
    };

    let master_id = seed_master_admin(&pool).await?;
    let (auth, auth_hdr) = master_auth(master_id, Some("sess-1"))?;
    let ck = encode_cluster_key_header_value(&cluster_key())?;

    let job_queue = PgJobQueue::new(pool.clone());
    job_queue.ensure_schema().await?;
    let job = EnqueueJob::new("Worker", json!({ "jobName": "DispatchAlert" }));
    let _ = job_queue.enqueue(&job).await?;
    sqlx::query(
        r#"INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error", "failed_at")
           VALUES (101, 'Worker', '{"jobName":"DispatchAlert"}'::jsonb, 3, 'SMTP timeout', NOW()),
                  (102, 'Workflow', '{"type":"Prune"}'::jsonb, 3, 'disk busy', NOW())"#,
    )
    .execute(&pool)
    .await?;

    let replica = ReplicaReads::new(pool.clone(), Arc::default());
    let health_settings = HealthSettings {
        install_kind: InstallKind::DockerCompose,
        is_enterprise_edition: Some(true),
        postgres_health: PostgresHealthSettings {
            volume: None,
            is_behind_pgbouncer: true,
            session: Some(ExpectedSession {
                lock_timeout_ms: 5_000,
                statement_timeout_ms: 30_000,
                disable_jit: true,
            }),
        },
        ..HealthSettings::default()
    };

    let state = state_with_pg(pool.clone(), EncryptionSecrets::new("enc-secret", None))
        .with_app_version("18.8.0-test")
        .with_health_settings(health_settings)
        .with_auth_resolver(auth.clone())
        .with_session_confirmation(Arc::new(StubSessionConfirmation {
            allow: AtomicBool::new(true),
        }))
        .with_clickhouse(ch)
        .with_cache(valkey)
        .with_scheduled_jobs(Arc::new(StubScheduledJobs { fail: false }))
        .with_update_source(Arc::new(StubUpdateSource))
        .with_license_source(Arc::new(StubLicenseSource))
        .with_enterprise_features(Arc::new(AllEnterpriseFeatures))
        .with_extended_channel_source(Arc::new(StubExtendedChannels))
        .with_workspace_app_source(Arc::new(StubWorkspaceApps))
        .with_server_setup_source(Arc::new(StubServerSetup))
        .with_device_poll_capacity_source(Arc::new(StubDevicePollCapacity))
        .with_read_replica(Some(replica))
        .with_network_check_options(NetworkCheckOptions::default())
        .with_network_settings(Arc::new(StubNetworkSettings { fail: false }))
        .with_network_check_key(&format!("ou-admin-audit:{}:net", Uuid::new_v4()))
        .with_address_check_key(&format!("ou-admin-audit:{}:addr", Uuid::new_v4()))
        .with_delivery_ledger_prefix(format!("ou-admin-audit:{}:deliv:", Uuid::new_v4()))
        .with_pg_installation_health(HealthThresholds::default());

    assert!(format!("{state:?}").contains("AdminState"));
    assert!(state.health_evaluator().is_some());

    let router = build_admin_router(state);
    let hdr = [("authorization", auth_hdr.as_str())];

    for path in [
        "/api/admin/health/clickhouse-capacity",
        "/api/admin/health/clickhouse-mutations",
        "/api/admin/health/migrations",
        "/api/admin/health/instance-health-logs?limit=10",
        "/api/admin/health/logs?limit=10",
        "/api/admin/health/findings-history",
        "/api/admin/health/capacity",
        "/api/admin/health/capacity/plan",
        "/api/admin/health/fleet",
        "/api/admin/health/probe-replicas",
        "/api/admin/health/versions",
        "/api/admin/health/running-processes",
        "/api/admin/health/processes",
        "/api/admin/health/job-failures",
        "/api/admin/health/queue-failures",
        "/api/admin/health/delivery",
        "/api/admin/health/receiving?days=7",
        "/api/admin/health/network",
        "/api/admin/health/postgres-lock-waits",
        "/api/admin/health/scheduled-jobs",
        "/api/admin/health/visitor-addresses",
    ] {
        let (status, body) = req_json(&router, Method::GET, path, &hdr, None).await?;
        assert_eq!(status, StatusCode::OK, "GET {path} -> {body}");
    }

    // Queue retry & discard + unknown/whitespace queue refusal
    let (st, body) = req_json(
        &router,
        Method::POST,
        "/api/admin/health/queues/Worker/failed-jobs/retry",
        &hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "queue": "Worker", "job": null, "action": "retry", "count": 1 })
    );
    let (st, body) = req_json(
        &router,
        Method::POST,
        "/api/admin/health/queues/Workflow/failed-jobs/discard",
        &hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "queue": "Workflow", "job": null, "action": "discard", "count": 1 })
    );
    let (st, _) = req_json(
        &router,
        Method::POST,
        "/api/admin/health/queues/%20/failed-jobs/retry",
        &hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = req_json(
        &router,
        Method::POST,
        "/api/admin/health/queues/%20/failed-jobs/discard",
        &hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // POST /api/admin/health/network & support-bundle (plain + gzip)
    let (st, body) = req_json(
        &router,
        Method::POST,
        "/api/admin/health/network",
        &hdr,
        Some(json!({ "address": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(body["result"].is_object());
    assert!(body["page"].is_object());

    let (st, body) = req_json(
        &router,
        Method::GET,
        "/api/admin/health/support-bundle",
        &hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(body.is_object());

    let gzip_req = Request::builder()
        .method(Method::POST)
        .uri("/api/admin/health/support-bundle")
        .header(CLUSTER_KEY_HEADER, ck.as_str())
        .header(header::ACCEPT_ENCODING, "gzip, deflate;q=0.5")
        .body(Body::empty())?;
    let gzip_resp = router.clone().oneshot(gzip_req).await?;
    assert_eq!(gzip_resp.status(), StatusCode::OK);
    assert_eq!(
        gzip_resp
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    let raw_gz = gzip_resp.into_body().collect().await?.to_bytes();
    let mut decoder = GzDecoder::new(&raw_gz[..]);
    let mut plain = String::new();
    decoder.read_to_string(&mut plain)?;
    let parsed_gz: Value = serde_json::from_str(&plain)?;
    assert!(parsed_gz.get("postgresSessionDiagnostics").is_some());

    // A concurrent lock wait in another database on the same PostgreSQL server must not leak
    // into this database's lock-waits response.
    let Some((_other_db, other_pool)) = fresh_pg().await? else {
        return Ok(());
    };
    sqlx::query(r#"CREATE TABLE IF NOT EXISTS "ou_audit_other_db_lock" (id int PRIMARY KEY)"#)
        .execute(&other_pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "ou_audit_other_db_lock" (id) VALUES (1) ON CONFLICT (id) DO NOTHING"#,
    )
    .execute(&other_pool)
    .await?;
    let mut other_tx = other_pool.begin().await?;
    sqlx::query(r#"SELECT id FROM "ou_audit_other_db_lock" WHERE id = 1 FOR UPDATE"#)
        .fetch_one(&mut *other_tx)
        .await?;
    let other_pool_wait = other_pool.clone();
    let other_waiter = tokio::spawn(async move {
        let _ = sqlx::query(r#"UPDATE "ou_audit_other_db_lock" SET id = 1 WHERE id = 1"#)
            .execute(&other_pool_wait)
            .await;
    });
    ou_db_pg::testing::until_a_statement_waits(&other_pool).await?;

    // Real PG lock wait visibility via postgres-lock-waits
    sqlx::query(r#"CREATE TABLE IF NOT EXISTS "ou_audit_lock_wait" (id int PRIMARY KEY)"#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "ou_audit_lock_wait" (id) VALUES (1) ON CONFLICT (id) DO NOTHING"#)
        .execute(&pool)
        .await?;
    let mut tx1 = pool.begin().await?;
    sqlx::query(r#"SELECT id FROM "ou_audit_lock_wait" WHERE id = 1 FOR UPDATE"#)
        .fetch_one(&mut *tx1)
        .await?;
    let pool_wait = pool.clone();
    let waiter = tokio::spawn(async move {
        let _ = sqlx::query(
            r#"UPDATE "ou_audit_lock_wait" SET id = 1 WHERE id = 1 -- PASSWORD 'of-a-statement'"#,
        )
        .execute(&pool_wait)
        .await;
    });
    ou_db_pg::testing::until_a_statement_waits(&pool).await?;
    let (st, lock_body) = req_json(
        &router,
        Method::GET,
        "/api/admin/health/postgres-lock-waits",
        &hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(lock_body["checked"], true);
    // Only this database's lock wait is shown, without the credential it names.
    assert_eq!(
        lock_body["waits"].as_array().map(Vec::len),
        Some(1),
        "{lock_body}"
    );
    assert_eq!(
        lock_body["waits"][0]["waitingQuery"],
        r#"UPDATE "ou_audit_lock_wait" SET id = 1 WHERE id = 1 -- PASSWORD '***REDACTED***'"#
    );
    tx1.rollback().await?;
    let _ = waiter.await;
    other_tx.rollback().await?;
    let _ = other_waiter.await;
    sqlx::query(r#"DROP TABLE IF EXISTS "ou_audit_lock_wait""#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DROP TABLE IF EXISTS "ou_audit_other_db_lock""#)
        .execute(&other_pool)
        .await?;

    Ok(())
}

#[tokio::test]
async fn backup_run_host_checks_and_disconnected_routes_cover_validation_and_errors() -> TestResult
{
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let master_id = seed_master_admin(&pool).await?;
    let (auth, auth_hdr) = master_auth(master_id, Some("sess-2"))?;
    let hdr = [("authorization", auth_hdr.as_str())];
    let ck = encode_cluster_key_header_value(&cluster_key())?;
    let ck_hdr = [(CLUSTER_KEY_HEADER, ck.as_str())];

    let router = build_admin_router(
        state_with_pg(pool.clone(), EncryptionSecrets::new("enc-secret", None))
            .with_auth_resolver(auth.clone()),
    );

    // backup-run validation + save + older-run preservation
    for bad in [
        json!({}),
        json!({ "succeeded": true, "sizeInBytes": 1234, "finishedAt": "not-a-date" }),
        json!({ "succeeded": true, "sizeInBytes": 1234, "source": "bogus" }),
    ] {
        let (st, _) = req_json(
            &router,
            Method::POST,
            "/api/admin/health/backup-run",
            &ck_hdr,
            Some(bad),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, body) = req_json(
        &router,
        Method::POST,
        "/api/admin/health/backup-run",
        &ck_hdr,
        Some(json!({
            "succeeded": true,
            "sizeInBytes": 2048,
            "clickhouse": "ok",
            "offsite": "ok",
            "verified": "ok",
            "verifySeconds": 12,
            "verifyWeekly": true,
            "source": "docker-compose"
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["recorded"], true);

    let (st, body) = req_json(
        &router,
        Method::POST,
        "/api/admin/health/backup-run",
        &ck_hdr,
        Some(json!({
            "succeeded": false,
            "refused": "no-room",
            "finishedAt": "2020-01-01T00:00:00Z"
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["succeeded"], true);

    // host-checks validation, persist, and stopped removal
    for bad in [
        json!({ "stopped": true, "tool": "unknown" }),
        json!({ "everyMinutes": 13, "report": { "schemaVersion": 1 } }),
        json!({ "everyMinutes": 60, "report": { "schemaVersion": 2 } }),
    ] {
        let (st, _) = req_json(
            &router,
            Method::POST,
            "/api/admin/health/host-checks",
            &ck_hdr,
            Some(bad),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, body) = req_json(
        &router,
        Method::POST,
        "/api/admin/health/host-checks",
        &ck_hdr,
        Some(json!({
            "everyMinutes": 60,
            "report": {
                "schemaVersion": 1,
                "tool": "npm-run-doctor",
                "checkedAt": Utc::now().to_rfc3339(),
                "findings": [
                    { "id": "disk-low", "level": "fix", "component": "disk", "title": "Low disk", "fix": "Free space" },
                    { "id": "ignored-info", "level": "info", "title": "Info" }
                ],
                "skipped": [
                    { "id": "skip-1", "component": "net", "title": "Skipped" }
                ]
            }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["findings"], 1);
    let (st, body) = req_json(
        &router,
        Method::POST,
        "/api/admin/health/host-checks",
        &ck_hdr,
        Some(json!({ "stopped": true, "tool": "npm-run-doctor" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["forgotten"], true);

    // Disconnected state & failing sources (no PG, unreachable CH, failing jobs & network settings)
    let bad_ch = unreachable_clickhouse()?;
    let disconnected = state_without_pg()
        .with_auth_resolver(auth.clone())
        .with_clickhouse(bad_ch)
        .with_scheduled_jobs(Arc::new(StubScheduledJobs { fail: true }))
        .with_network_settings(Arc::new(StubNetworkSettings { fail: true }));
    let dis_router = build_admin_router(disconnected);
    for path in [
        "/api/admin/health/clickhouse-capacity",
        "/api/admin/health/clickhouse-mutations",
        "/api/admin/health/instance-health-logs",
        "/api/admin/health/job-failures",
        "/api/admin/health/queue-failures",
        "/api/admin/health/delivery",
        "/api/admin/health/receiving",
        "/api/admin/health/postgres-lock-waits",
        "/api/admin/health/scheduled-jobs",
    ] {
        let (st, _) = req_json(&dis_router, Method::GET, path, &hdr, None).await?;
        assert_eq!(st, StatusCode::OK, "disconnected GET {path}");
    }
    let (st, _) = req_json(
        &dis_router,
        Method::POST,
        "/api/admin/health/network",
        &hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    let no_net_router = build_admin_router(state_without_pg().with_auth_resolver(auth));
    let (st, _) = req_json(
        &no_net_router,
        Method::POST,
        "/api/admin/health/network",
        &hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    Ok(())
}

/// The page gives the administrator a reference: the log has its line, which says what failed.
#[tokio::test]
async fn self_monitoring_without_a_database_says_so_in_the_log_under_its_reference() -> TestResult {
    let (auth, auth_hdr) = master_auth(Uuid::new_v4(), None)?;
    let server = RuntimeState::new("api", "OneUptime", "18.8.0", "sha");
    server.gate().open();
    let pages = build_admin_router(state_without_pg().with_auth_resolver(auth));
    let router = build_runtime_router(server, pages);
    let headers = [
        ("authorization", auth_hdr.as_str()),
        ("x-request-id", "1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d"),
    ];
    let turned_on = json!({ "enabled": true });
    for (method, sent) in [(Method::GET, None), (Method::POST, Some(turned_on))] {
        let log = PrintedLog::default();
        let listening = log.listen(None);
        let path = "/api/admin/self-monitoring";
        let (status, body) = req_json(&router, method.clone(), path, &headers, sent).await?;
        drop(listening);
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["reference"], "1a2b3c4d");
        let line = format!(
            " ERROR [ref 1a2b3c4d] {method} {path} was answered 500: this server has no database"
        );
        let lines = log.lines();
        assert!(lines.iter().any(|said| said.ends_with(&line)), "{lines:?}");
    }
    Ok(())
}

#[tokio::test]
async fn admin_health_actions_cover_every_action_kind_and_refusal_branch() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let Some(ch) = connect_clickhouse()? else {
        return Ok(());
    };

    let master_id = seed_master_admin(&pool).await?;
    let (auth, auth_hdr) = master_auth(master_id, Some("sess-action"))?;
    let hdr = [("authorization", auth_hdr.as_str())];

    let job_queue = PgJobQueue::new(pool.clone());
    job_queue.ensure_schema().await?;
    sqlx::query(
        r#"INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error", "failed_at")
           VALUES (201, 'mail', '{"jobName":"Send"}'::jsonb, 3, 'err', NOW())"#,
    )
    .execute(&pool)
    .await?;

    let confirm = Arc::new(StubSessionConfirmation {
        allow: AtomicBool::new(false),
    });
    let gate = Arc::new(Notify::new());
    let gate_runner = Arc::clone(&gate);
    let runner = MigrationsRunner::new(move || {
        let g = Arc::clone(&gate_runner);
        Box::pin(async move {
            g.notified().await;
            Ok("done".to_string())
        })
    });

    // Missing session confirmation -> 503
    let no_confirm_router = build_admin_router(
        state_with_pg(pool.clone(), EncryptionSecrets::new("enc-secret", None))
            .with_auth_resolver(auth.clone()),
    );
    let (st, _) = req_json(
        &no_confirm_router,
        Method::POST,
        "/api/admin/health/actions/enable-clickhouse-pruning",
        &hdr,
        Some(json!({ "triggerPercent": 80, "targetPercent": 60 })),
    )
    .await?;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    // Default AdminState (Community Edition, is_enterprise_edition = None) fails closed with 402
    // on both Enterprise health actions BEFORE session confirmation.
    let ce_router = build_admin_router(
        state_with_pg(pool.clone(), EncryptionSecrets::new("enc-secret", None))
            .with_auth_resolver(auth.clone())
            .with_session_confirmation(confirm.clone()),
    );
    for (kind, payload) in [
        (
            "kill-clickhouse-mutation",
            json!({ "database": "default", "table": "t", "mutation": "m1" }),
        ),
        ("terminate-postgres-backend", json!({ "pid": 12345 })),
    ] {
        let (st, body) = req_json(
            &ce_router,
            Method::POST,
            &format!("/api/admin/health/actions/{kind}"),
            &hdr,
            Some(payload),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::PAYMENT_REQUIRED,
            "default CE {kind}: {body}"
        );
        assert_eq!(body["error"], COMMUNITY_EDITION_MESSAGE);
    }

    // Even when HealthSettings sets is_enterprise_edition = Some(true), an Enterprise server
    // without a valid license covering "instance-health" (missing, expired, or unlicensed) MUST
    // return 402 with LICENSE_REQUIRED_MESSAGE rather than failing open or bypassing the license.
    #[derive(Debug)]
    struct UnlicensedEnterprise;
    impl EnterpriseFeatures for UnlicensedEnterprise {
        fn is_feature_active(&self, _feature: &str) -> bool {
            false
        }
        fn feature_availability(&self, _feature: &str) -> Result<(), FeatureUnavailable> {
            Err(FeatureUnavailable::LicenseRequired)
        }
        fn is_enterprise_edition(&self) -> bool {
            true
        }
    }

    #[derive(Debug)]
    struct EnterpriseWithoutInstanceHealth;
    impl EnterpriseFeatures for EnterpriseWithoutInstanceHealth {
        fn is_feature_active(&self, feature: &str) -> bool {
            feature == "help-and-support"
        }
        fn is_enterprise_edition(&self) -> bool {
            true
        }
    }

    let confirmed_ok = Arc::new(StubSessionConfirmation {
        allow: AtomicBool::new(true),
    });
    for (label, features, expected_msg) in [
        (
            "community-with-ee-health-setting",
            Arc::new(CommunityEditionFeatures) as Arc<dyn EnterpriseFeatures>,
            COMMUNITY_EDITION_MESSAGE,
        ),
        (
            "unlicensed-or-expired-ee",
            Arc::new(UnlicensedEnterprise) as Arc<dyn EnterpriseFeatures>,
            LICENSE_REQUIRED_MESSAGE,
        ),
        (
            "ee-without-instance-health-feature",
            Arc::new(EnterpriseWithoutInstanceHealth) as Arc<dyn EnterpriseFeatures>,
            LICENSE_REQUIRED_MESSAGE,
        ),
    ] {
        let gated_router = build_admin_router(
            state_with_pg(pool.clone(), EncryptionSecrets::new("enc-secret", None))
                .with_health_settings(HealthSettings {
                    is_enterprise_edition: Some(true),
                    ..HealthSettings::default()
                })
                .with_enterprise_features(features)
                .with_auth_resolver(auth.clone())
                .with_session_confirmation(confirmed_ok.clone()),
        );
        for (kind, payload) in [
            (
                "kill-clickhouse-mutation",
                json!({ "database": "default", "table": "t", "mutation": "m1" }),
            ),
            ("terminate-postgres-backend", json!({ "pid": 12345 })),
        ] {
            let (st, body) = req_json(
                &gated_router,
                Method::POST,
                &format!("/api/admin/health/actions/{kind}"),
                &hdr,
                Some(payload),
            )
            .await?;
            assert_eq!(st, StatusCode::PAYMENT_REQUIRED, "{label} {kind}: {body}");
            assert_eq!(body["error"], expected_msg, "{label} {kind}");
        }
    }

    let ee_state = state_with_pg(pool.clone(), EncryptionSecrets::new("enc-secret", None))
        .with_auth_resolver(auth.clone())
        .with_clickhouse(ch)
        .with_enterprise_features(Arc::new(AllEnterpriseFeatures))
        .with_session_confirmation(confirm.clone())
        .with_test_email(Arc::new(StubTestEmail {
            answer: json!({ "result": "accepted", "sentThrough": "SMTP" }),
        }))
        .with_migrations_runner(runner);
    let ee_router = build_admin_router(ee_state);

    // Unconfirmed session -> 403 with refusalCode
    let (st, body) = req_json(
        &ee_router,
        Method::POST,
        "/api/admin/health/actions/enable-clickhouse-pruning",
        &hdr,
        Some(json!({ "triggerPercent": 80, "targetPercent": 60 })),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["refusalCode"], "reauth-required");

    // Confirm session and test invalid JSON + bad inputs
    confirm.allow.store(true, Ordering::SeqCst);
    let raw_req = Request::builder()
        .method(Method::POST)
        .uri("/api/admin/health/actions/enable-clickhouse-pruning")
        .header("authorization", auth_hdr.as_str())
        .body(Body::from("{bad"))?;
    assert_eq!(
        ee_router.clone().oneshot(raw_req).await?.status(),
        StatusCode::BAD_REQUEST
    );

    for (kind, payload) in [
        ("unknown-fix", json!({})),
        (
            "enable-clickhouse-pruning",
            json!({ "triggerPercent": 50, "targetPercent": 60 }),
        ),
        (
            "enable-clickhouse-pruning",
            json!({ "triggerPercent": 0, "targetPercent": 10 }),
        ),
        ("retry-failed-jobs", json!({ "queue": "bad queue!" })),
        (
            "kill-clickhouse-mutation",
            json!({ "database": "", "table": "t", "mutation": "m" }),
        ),
        ("terminate-postgres-backend", json!({ "pid": -5 })),
    ] {
        let (st, _) = req_json(
            &ee_router,
            Method::POST,
            &format!("/api/admin/health/actions/{kind}"),
            &hdr,
            Some(payload),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{kind} bad payload");
    }

    // Success & edge paths for every action kind
    let (st, body) = req_json(
        &ee_router,
        Method::POST,
        "/api/admin/health/actions/enable-clickhouse-pruning",
        &hdr,
        Some(json!({ "triggerPercent": 85, "targetPercent": "65" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["isDone"], true);

    let (st, body) = req_json(
        &ee_router,
        Method::POST,
        "/api/admin/health/actions/retry-failed-jobs",
        &hdr,
        Some(json!({ "queue": "mail" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["failedJobs"]["count"], 1);

    let (st, body) = req_json(
        &ee_router,
        Method::POST,
        "/api/admin/health/actions/send-test-email",
        &hdr,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["isDone"], true);

    for (result_str, msg) in [("not-set-up", ""), ("refused", "550 rejected")] {
        let r = build_admin_router(
            state_with_pg(pool.clone(), EncryptionSecrets::new("enc-secret", None))
                .with_auth_resolver(auth.clone())
                .with_session_confirmation(confirm.clone())
                .with_test_email(Arc::new(StubTestEmail {
                    answer: json!({ "result": result_str, "message": msg }),
                })),
        );
        let (st, body) = req_json(
            &r,
            Method::POST,
            "/api/admin/health/actions/send-test-email",
            &hdr,
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["isDone"], false);
    }

    let (st, body1) = req_json(
        &ee_router,
        Method::POST,
        "/api/admin/health/actions/rerun-pending-migrations",
        &hdr,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body1["isDone"], true);
    let (st, body2) = req_json(
        &ee_router,
        Method::POST,
        "/api/admin/health/actions/rerun-pending-migrations",
        &hdr,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body2["isDone"], true);
    gate.notify_waiters();

    let rotating_router = build_admin_router(
        state_with_pg(
            pool.clone(),
            EncryptionSecrets::new("new-secret", Some("old-secret".to_string())),
        )
        .with_auth_resolver(auth.clone())
        .with_session_confirmation(confirm.clone()),
    );
    let (st, _) = req_json(
        &rotating_router,
        Method::POST,
        "/api/admin/health/actions/adopt-encryption-secret",
        &hdr,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, adopt1) = req_json(
        &ee_router,
        Method::POST,
        "/api/admin/health/actions/adopt-encryption-secret",
        &hdr,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(adopt1["adoption"].is_object());
    let (st, adopt2) = req_json(
        &ee_router,
        Method::POST,
        "/api/admin/health/actions/adopt-encryption-secret",
        &hdr,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(adopt2["isDone"], false);

    let (st, mut_body) = req_json(
        &ee_router,
        Method::POST,
        "/api/admin/health/actions/kill-clickhouse-mutation",
        &hdr,
        Some(json!({ "database": "default", "table": "no_such_table", "mutation": "m_0" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mut_body["isDone"], false);

    let (st, term_body) = req_json(
        &ee_router,
        Method::POST,
        "/api/admin/health/actions/terminate-postgres-backend",
        &hdr,
        Some(json!({ "pid": "999999" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(term_body["isDone"], false);

    // Disconnected PG/CH action refusals
    let no_pg_router = build_admin_router(
        state_without_pg()
            .with_auth_resolver(auth)
            .with_enterprise_features(Arc::new(AllEnterpriseFeatures))
            .with_session_confirmation(confirm),
    );
    for (kind, payload) in [
        (
            "enable-clickhouse-pruning",
            json!({ "triggerPercent": 80, "targetPercent": 60 }),
        ),
        ("retry-failed-jobs", json!({ "queue": "mail" })),
        ("send-test-email", json!({})),
        ("rerun-pending-migrations", json!({})),
        ("adopt-encryption-secret", json!({})),
        (
            "kill-clickhouse-mutation",
            json!({ "database": "d", "table": "t", "mutation": "m" }),
        ),
        ("terminate-postgres-backend", json!({ "pid": 123 })),
    ] {
        let (st, _) = req_json(
            &no_pg_router,
            Method::POST,
            &format!("/api/admin/health/actions/{kind}"),
            &hdr,
            Some(payload),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "no-pg {kind}");
    }

    Ok(())
}

#[tokio::test]
async fn health_history_record_read_and_prune_live_pg() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let actor_id = seed_master_admin(&pool).await?;

    let mk_finding = |id: &str, level: InstallationHealthLevel| HealthFinding {
        id: id.to_string(),
        level,
        title: format!("Title {id}"),
        words: format!("Words {id}"),
        fix: None,
        values: BTreeMap::new(),
        plurals: None,
        times: None,
        details: None,
        admin_path: Some("/health".to_string()),
        guide_path: None,
        links: None,
        action: None,
        sentence: format!("Sentence {id}"),
        fix_sentence: None,
    };

    let t0 = Utc::now() - ChronoDuration::minutes(30);
    let checked = vec!["postgres".to_string(), "valkey".to_string()];
    let check1 = HealthCheck {
        checked_at: t0,
        findings: vec![
            mk_finding("postgres-connections", InstallationHealthLevel::Warn),
            mk_finding("valkey-down", InstallationHealthLevel::Fix),
        ],
        checked: checked.clone(),
        unchecked: Vec::new(),
    };
    let r1 = health_history::record_check(&pool, &check1).await?;
    assert_eq!(r1.opened, 2);
    assert_eq!(r1.warn_count, 1);
    assert_eq!(r1.fix_count, 1);

    // Second check: postgres-connections worsens Warn -> Fix; valkey-down not seen (clear 1)
    let t1 = t0 + ChronoDuration::minutes(5);
    let check2 = HealthCheck {
        checked_at: t1,
        findings: vec![mk_finding(
            "postgres-connections",
            InstallationHealthLevel::Fix,
        )],
        checked: checked.clone(),
        unchecked: Vec::new(),
    };
    let r2 = health_history::record_check(&pool, &check2).await?;
    assert_eq!(r2.seen, 1);
    assert_eq!(r2.not_seen, 1);

    // Third check: valkey-down still absent -> closes period
    let t2 = t0 + ChronoDuration::minutes(10);
    let check3 = HealthCheck {
        checked_at: t2,
        findings: vec![mk_finding(
            "postgres-connections",
            InstallationHealthLevel::Fix,
        )],
        checked,
        unchecked: Vec::new(),
    };
    let r3 = health_history::record_check(&pool, &check3).await?;
    assert!(r3.closed >= 1 || r3.not_seen >= 1);

    let open = health_history::read_open_periods(&pool).await?;
    assert!(!open.is_empty());

    let periods = health_history::read_periods(&pool, t0 - ChronoDuration::hours(1), 50).await?;
    assert_eq!(periods.len(), 2);

    // Insert recent + old InstanceChangeEvent, old closed period, and old check run for history & prune
    let now = Utc::now();
    let old = now - ChronoDuration::days(120);
    sqlx::query(
        r#"INSERT INTO "InstanceChangeEvent" ("_id", "kind", "occurredAt", "appVersion", "actorUserId", "summary", "metadata", "version")
           VALUES ($1, 'version-changed', $2, '18.8.0', $3, 'Upgraded', '{"from":"18.7.0"}'::jsonb, 1),
                  ($4, 'version-changed', $5, '18.1.0', NULL, 'Ancient', '{}'::jsonb, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(now - ChronoDuration::minutes(5))
    .bind(actor_id)
    .bind(Uuid::new_v4())
    .bind(old)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "InstanceHealthCheckRun" ("_id", "checkedAt", "fixCount", "warnCount", "isComplete", "version")
           VALUES ($1, $2, 0, 0, true, 1)"#,
    )
    .bind(Uuid::now_v7())
    .bind(old)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "InstanceHealthFindingPeriod"
           ("_id", "findingKey", "findingId", "level", "lastLevel", "openedAt", "lastSeenAt", "closedAt", "checkCount", "clearCheckCount", "worstFinding", "lastFinding", "version")
           VALUES ($1, 'old-finding', 'old-finding', 'warn', 'warn', $2, $2, $2, 1, 2, '{"id":"old-finding"}'::jsonb, '{"id":"old-finding"}'::jsonb, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(old)
    .execute(&pool)
    .await?;

    let history = health_history::read_history(
        &pool,
        7,
        health_history::history_timezone(Some("UTC")),
        now,
        true,
    )
    .await?;
    assert!(history.periods.len() >= 2);
    assert!(!history.changes.is_empty());

    let pruned = health_history::prune(&pool).await?;
    assert_eq!(pruned.periods, 1);
    assert_eq!(pruned.checks, 1);
    assert_eq!(pruned.changes, 1);

    Ok(())
}

#[tokio::test]
async fn self_monitoring_and_support_bundle_probes_cover_live_records() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    let Some(ch) = connect_clickhouse()? else {
        return Ok(());
    };

    let master_id = seed_master_admin(&pool).await?;
    let project_id = Uuid::new_v4();
    let dashboard_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let key_id = Uuid::new_v4();
    let service_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, NOW(), NOW(), 1, 'Self Mon Project', $2)"#,
    )
    .bind(project_id)
    .bind(format!("self-mon-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Dashboard" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "dashboardViewConfig")
           VALUES ($1, NOW(), NOW(), 1, $2, 'System Overview', $3, '{}'::jsonb)"#,
    )
    .bind(dashboard_id)
    .bind(project_id)
    .bind(format!("dash-{}", dashboard_id.simple()))
    .execute(&pool)
    .await?;

    let monitor_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
           VALUES ($1, NOW(), NOW(), 1, $2, 'Operational', $3, '#00ff00', true, 1)"#,
    )
    .bind(monitor_status_id)
    .bind(project_id)
    .bind(format!("ms-{}", monitor_status_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, NOW(), NOW(), 1, $2, 'App Health', $3, 'API', $4)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", monitor_id.simple()))
    .bind(monitor_status_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "secretKey", "isEnabled", "expiresAt")
           VALUES ($1, NOW(), NOW(), 1, $2, 'Self Key', $3, true, NOW() + INTERVAL '30 days')"#,
    )
    .bind(key_id)
    .bind(project_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug")
           VALUES ($1, NOW(), NOW(), 1, $2, 'oneuptime-app', $3)"#,
    )
    .bind(service_id)
    .bind(project_id)
    .bind(format!("svc-{}", service_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "createdAt", "updatedAt", "version", "name", "slug", "key", "probeVersion", "isGlobalProbe", "connectionStatus", "lastAlive", "reportedVersion", "devicePollsLateSince", "devicePollsLastLateAt", "devicePollsLastLateDueAt")
           VALUES ($1, NOW(), NOW(), 1, 'Global-US', $2, $3, '18.8.0', true, 'connected', NOW(), '18.8.0', NOW() - INTERVAL '10 minutes', NOW(), NOW() - INTERVAL '2 minutes'),
                  ($4, NOW(), NOW(), 1, 'Global-EU', $5, $6, '18.8.0', true, 'disconnected', NOW() - INTERVAL '3 hours', '18.8.0', NULL, NULL, NULL)"#,
    )
    .bind(probe_id)
    .bind(format!("probe-{}", probe_id.simple()))
    .bind(Uuid::new_v4().to_string())
    .bind(Uuid::new_v4())
    .bind(format!("probe-eu-{}", Uuid::new_v4().simple()))
    .bind(Uuid::new_v4().to_string())
    .execute(&pool)
    .await?;

    let self_mon_json = json!({
        "enabled": true,
        "projectId": project_id.to_string(),
        "dashboardId": dashboard_id.to_string(),
        "telemetryIngestionKeyId": key_id.to_string(),
        "monitorIds": [monitor_id.to_string()],
        "changedAt": Utc::now().to_rfc3339(),
        "changedByUserId": master_id.to_string(),
    });
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "selfMonitoring" = $1, "updatedAt" = NOW() WHERE "deletedAt" IS NULL"#,
    )
    .bind(&self_mon_json)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    for (domain, exp) in [
        ("expired.example.test", now - ChronoDuration::days(2)),
        ("soon.example.test", now + ChronoDuration::days(5)),
        ("admin.example.test", now + ChronoDuration::days(60)),
    ] {
        sqlx::query(
            r#"INSERT INTO "AcmeCertificate" ("_id", "createdAt", "updatedAt", "version", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt")
               VALUES ($1, NOW(), NOW(), 1, $2, 'cert', 'key', NOW() - INTERVAL '85 days', $3)"#,
        )
        .bind(Uuid::new_v4())
        .bind(domain)
        .bind(exp)
        .execute(&pool)
        .await?;
    }

    let (auth, auth_hdr) = master_auth(master_id, Some("sess-sm"))?;
    let sm_router = build_admin_router(
        state_with_pg(pool.clone(), EncryptionSecrets::new("enc-secret", None))
            .with_record_service(record_service(&pool, "enc-secret")?)
            .with_auth_resolver(auth),
    );
    let hdr = [("authorization", auth_hdr.as_str())];
    let path = "/api/admin/self-monitoring";
    let (st, page) = req_json(&sm_router, Method::GET, path, &hdr, None).await?;
    assert_eq!(st, StatusCode::OK, "{page}");
    assert_eq!(page["enabled"], true);
    assert_eq!(page["isIngestionKeyUsable"], true);
    for (made, name) in [
        (&page["project"], "Self Mon Project"),
        (&page["dashboard"], "System Overview"),
        (&page["ingestionKey"], "Self Key"),
        (&page["monitors"][0], "App Health"),
        (&page["services"][0], "oneuptime-app"),
    ] {
        assert_eq!(made["name"], name, "{page}");
    }

    // Seed dead-letter jobs across 2 queues before building full support bundle
    let job_queue = PgJobQueue::new(pool.clone());
    job_queue.ensure_schema().await?;
    sqlx::query(
        r#"INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error", "failed_at")
           VALUES (301, 'paging', '{"jobName":"PageUser"}'::jsonb, 3, 'password=secret123 timeout', NOW()),
                  (302, 'paging', '{"jobName":"PageUser"}'::jsonb, 3, 'timeout', NOW()),
                  (303, 'notifications', '{"jobName":"SendEmail"}'::jsonb, 3, 'refused', NOW()),
                  (304, 'notifications', '{"jobName":"SendEmail"}'::jsonb, 3, 'refused', NOW())"#,
    )
    .execute(&pool)
    .await?;

    let mut settings = HealthSettings::default();
    settings.postgres_health.session = Some(ExpectedSession {
        lock_timeout_ms: 5_000,
        statement_timeout_ms: 30_000,
        disable_jit: true,
    });
    let state = state_with_pg(pool.clone(), EncryptionSecrets::new("enc-secret", None))
        .with_health_settings(settings)
        .with_clickhouse(ch.clone())
        .with_cache(valkey)
        .with_device_poll_capacity_source(Arc::new(StubDevicePollCapacity))
        .with_address_check_options(AddressCheckOptions::new(
            false,
            "127.0.0.1:1",
            Arc::new(|_| "proof".to_string()),
        ));

    let bundle = support_bundle::build(&state).await;
    assert!(bundle.get("postgresSessionDiagnostics").is_some());
    assert!(bundle.get("clickhouseDiagnostics").is_some());
    assert!(bundle.get("clickhouseTelemetryIngestion").is_some());
    assert!(bundle.get("probeFleetDiagnostics").is_some());
    assert!(bundle.get("globalProbesBehind").is_some());
    assert_eq!(bundle["tlsCertificates"]["expiredCount"], 1);
    assert_eq!(bundle["tlsCertificates"]["expiringSoonCount"], 1);
    assert!(bundle["queueDiagnostics"].is_array());

    // PgInstallationHealthFindings checks with failing queues, disconnected global probe,
    // no workers for paging/notifications/other queues, and failing Valkey backend.
    let eval = PgInstallationHealthFindings::new(pool.clone())
        .with_clickhouse(ch)
        .with_cache(Arc::new(FailingCacheBackend))
        .with_thresholds(HealthThresholds {
            queue_job_failures: 2,
            disk_warn_free_percent: 99.9,
            disk_fix_free_percent: 99.5,
            ..HealthThresholds::default()
        })
        .with_monitored_queues(vec![
            "paging".to_string(),
            "notifications".to_string(),
            "custom-queue".to_string(),
        ]);
    let report = eval.evaluate_detailed().await;
    let ids: Vec<&str> = report.findings.iter().map(|f| f.id.as_str()).collect();
    assert!(ids.contains(&"background-jobs-failing"), "{ids:?}");
    assert!(ids.contains(&"no-queue-workers"), "{ids:?}");
    assert!(
        ids.iter()
            .any(|id| id.starts_with("global-probe-disconnected-")),
        "{ids:?}"
    );
    assert!(
        ids.iter().any(|id| id.contains("valkey")),
        "expected valkey finding: {ids:?}"
    );

    // POST /api/admin/self-monitoring on an empty GlobalConfig (INSERT) + UPDATE branch
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    let (st, sm_created) = req_json(
        &sm_router,
        Method::POST,
        path,
        &hdr,
        Some(json!({ "enabled": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sm_created["enabled"], true);

    let (st, sm_updated) = req_json(
        &sm_router,
        Method::POST,
        path,
        &hdr,
        Some(json!({ "enabled": false })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sm_updated["enabled"], false);

    Ok(())
}

#[derive(Debug)]
struct StubHealthFindings;

#[async_trait]
impl InstallationHealthFindings for StubHealthFindings {
    async fn findings(&self) -> Result<Vec<InstallationHealthFinding>, String> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn evaluator_terminate_blocker_ca_bundle_and_process_registry_live() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    let Some(ch) = connect_clickhouse()? else {
        return Ok(());
    };

    // 1. server_health_evaluator + with_installation_health
    let env = ou_config::EnvSource::from_pairs([
        ("SELF_HEARTBEAT_URL", "https://hb.example.com/ping"),
        ("POSTGRES_VOLUME_SIZE_BYTES", "10737418240"),
    ]);
    let evaluator = server_health_evaluator(
        pool.clone(),
        &env,
        true,
        Some(ch.clone()),
        Some(valkey.clone()),
    );
    let report = evaluator.evaluate_detailed().await;
    assert!(report.checked_at <= Utc::now() + ChronoDuration::seconds(5));

    // 2. Trusted CA certificate support-bundle paths (valid PEM, empty file, missing file)
    let tmp_dir = std::env::temp_dir().join(format!("ou-admin-ca-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&tmp_dir)?;
    let valid_pem = tmp_dir.join("ca.pem");
    let empty_pem = tmp_dir.join("empty.pem");
    let missing_pem = tmp_dir.join("missing.pem");
    let cert_params = rcgen::CertificateParams::new(vec!["ca.example.test".to_string()])?;
    let key_pair = rcgen::KeyPair::generate()?;
    let cert = cert_params.self_signed(&key_pair)?;
    std::fs::write(&valid_pem, cert.pem())?;
    std::fs::write(&empty_pem, "")?;

    for (path, expected_problem) in [
        (&valid_pem, Value::Null),
        (&empty_pem, json!("no-certificates")),
        (&missing_pem, json!("unreadable")),
    ] {
        let mut settings = HealthSettings::default();
        settings.runtime_config.trusted_ca_file = Some(path.to_string_lossy().into_owned());
        let st = state_with_pg(pool.clone(), EncryptionSecrets::new("enc-secret", None))
            .with_health_settings(settings)
            .with_installation_health(Arc::new(StubHealthFindings));
        let bundle = support_bundle::build(&st).await;
        assert_eq!(bundle["trustedCaCertificates"]["problem"], expected_problem);
    }
    let _ = std::fs::remove_dir_all(&tmp_dir);

    // 3. ProcessRegistry::run with isolated keys + immediate stop signal
    let keys = isolated_process_keys();
    let identity = ProcessIdentity::new("app", "18.8.0-test", &env, Utc::now());
    let reg = Arc::new(ProcessRegistry::new(
        identity,
        process_config(&env),
        Arc::clone(&valkey),
        keys.clone(),
    ));
    let stop = Arc::new(Notify::new());
    let stop_trigger = Arc::clone(&stop);
    let run_handle = tokio::spawn(Arc::clone(&reg).run(async move {
        stop_trigger.notified().await;
    }));
    tokio::time::sleep(Duration::from_millis(80)).await;
    stop.notify_one();
    let _ = run_handle.await;
    let _ = valkey.delete(&keys.views).await;
    let _ = valkey.delete(&keys.boots).await;

    // 4. Terminate a REAL blocking PG backend via POST /api/admin/health/actions/terminate-postgres-backend
    let master_id = seed_master_admin(&pool).await?;
    let (auth, auth_hdr) = master_auth(master_id, Some("sess-term"))?;
    let hdr = [("authorization", auth_hdr.as_str())];
    let confirm = Arc::new(StubSessionConfirmation {
        allow: AtomicBool::new(true),
    });
    let term_router = build_admin_router(
        state_with_pg(pool.clone(), EncryptionSecrets::new("enc-secret", None))
            .with_auth_resolver(auth)
            .with_enterprise_features(Arc::new(AllEnterpriseFeatures))
            .with_session_confirmation(confirm),
    );
    sqlx::query(r#"CREATE TABLE IF NOT EXISTS "ou_audit_term_lock" (id int PRIMARY KEY)"#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "ou_audit_term_lock" (id) VALUES (1) ON CONFLICT (id) DO NOTHING"#)
        .execute(&pool)
        .await?;
    let mut blocker_conn = pool.acquire().await?;
    let blocker_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker_conn)
        .await?;
    sqlx::query("BEGIN").execute(&mut *blocker_conn).await?;
    sqlx::query(r#"SELECT id FROM "ou_audit_term_lock" WHERE id = 1 FOR UPDATE"#)
        .fetch_one(&mut *blocker_conn)
        .await?;
    let pool_wait = pool.clone();
    let waiter = tokio::spawn(async move {
        let _ = sqlx::query(r#"UPDATE "ou_audit_term_lock" SET id = 1 WHERE id = 1"#)
            .execute(&pool_wait)
            .await;
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (st, term_ans) = req_json(
        &term_router,
        Method::POST,
        "/api/admin/health/actions/terminate-postgres-backend",
        &hdr,
        Some(json!({ "pid": blocker_pid })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(term_ans["isDone"], true);
    drop(blocker_conn);
    let _ = waiter.await;
    sqlx::query(r#"DROP TABLE IF EXISTS "ou_audit_term_lock""#)
        .execute(&pool)
        .await?;

    Ok(())
}
