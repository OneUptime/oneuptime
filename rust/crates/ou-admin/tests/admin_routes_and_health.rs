//! Comprehensive live PostgreSQL, ClickHouse, and Valkey DB 3 integration tests
//! for `ou-admin` (#14023):
//! - Master-admin auth guard across all `/api/admin/*` routes
//! - `GET /metrics/probe-scheduling` over live `"Probe"`, `"MonitorProbe"`, and Valkey
//! - `GET /api/admin/health` & `GET /status/health` with real `PgInstallationHealthFindings`
//! - `GET`/`POST /api/admin/log-level` & `POST /api/admin/log-level/end`
//! - `GET /api/admin/configuration` secret redaction & placeholder detection
//! - `GET`/`POST /api/admin/self-monitoring` with live `"GlobalConfig"`

use std::io::Read as _;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use flate2::read::GzDecoder;
use http_body_util::BodyExt as _;
use ou_admin::address_check::AddressCheckOptions;
use ou_admin::admin_configuration::AdminConfigSnapshot;
use ou_admin::admin_log_level::{
    DynamicLogLevelController, LogLevelSwitch, RaisedLogLevel, RaisedLogsOf,
};
use ou_admin::admin_self_monitoring::{
    SELF_MONITORING_BUSY_MESSAGE, SELF_MONITORING_DASHBOARD_NAME,
    SELF_MONITORING_ENABLED_REQUIRED_MESSAGE, SELF_MONITORING_INGESTION_KEY_NAME,
    SELF_MONITORING_ON_CLOUD_MESSAGE, SELF_MONITORING_PROJECT_NAME,
};
use ou_admin::certificates::EncryptionSecrets;
use ou_admin::health_findings::HealthThresholds;
use ou_admin::server_setup_backups::changed_command_notice;
use ou_admin::{build_admin_router, AdminServices, AdminSettings, AdminState, HealthSettings};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, UserSessionClaims};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::{CacheBackend, CacheStructures, LocalCacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::enterprise_features::{EnterpriseFeatures, COMMUNITY_EDITION_MESSAGE};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_model_hooks::dashboard::template_view_config;
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, WrongClusterKeyLimit,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt as _;
use tracing::level_filters::LevelFilter;
use url::Url;
use uuid::Uuid;

#[path = "admin/record_service.rs"]
mod record_service;
use record_service::record_service;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn fresh_pg(
) -> Result<Option<(ou_testkit::TestPgDatabase, PgPool)>, Box<dyn std::error::Error>> {
    match ou_db_pg::testing::fresh_pool().await {
        Ok(Some(pair)) => Ok(Some(pair)),
        Ok(None) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            Ok(None)
        }
        Ok(None) => Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into()),
        Err(_err) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            Ok(None)
        }
        Err(err) => Err(err.into()),
    }
}

async fn connect_valkey() -> Result<Option<Arc<ValkeyCacheBackend>>, Box<dyn std::error::Error>> {
    match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.is_empty() => Ok(Some(Arc::new(ValkeyCacheBackend::connect(&url).await?))),
        _ if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => Ok(None),
        _ => Err("OU_TEST_VALKEY_URL is required when OU_TEST_REQUIRE_SERVICES=1".into()),
    }
}

fn connect_clickhouse() -> Result<Option<Arc<ClickHouseClient>>, Box<dyn std::error::Error>> {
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

fn base_admin_state(pool: PgPool) -> AdminState {
    let rl = Arc::new(InMemoryRateLimitStore::new());
    let cluster_key = Arc::new(ClusterKeyAuthorization::new(
        Some("test-cluster-key".to_string()),
        "test-signing-key",
        Arc::new(WrongClusterKeyLimit::new(rl)),
        ClientIpResolver::new(1),
    ));
    AdminState::new(
        pool,
        AdminSettings {
            host: "admin.example.test".to_string(),
            encryption: EncryptionSecrets::new("enc-secret", None),
        },
        AdminServices {
            cluster_key,
            rate_limit_store: None,
            client_ip: ClientIpResolver::new(1),
            installation_health: None,
        },
    )
    // Keys of this state's own: a test reads no process another one left in
    // the Valkey every test shares (#14998).
    .with_process_registry_keys(ou_admin::process_registry::ProcessRegistryKeys {
        views: format!("ou-admin-test:{}:process-registry:views", Uuid::new_v4()),
        boots: format!("ou-admin-test:{}:process-registry:boots", Uuid::new_v4()),
    })
}

async fn send(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, String, Value), Box<dyn std::error::Error>> {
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
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, text, parsed))
}

async fn seed_master_admin(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let slug = format!("master-{}", id.simple());
    let email = format!("{slug}@example.com");
    sqlx::query(
        r#"
        INSERT INTO "User" ("_id", "createdAt", "updatedAt", "version", "email", "slug", "isMasterAdmin")
        VALUES ($1, NOW(), NOW(), 1, $2, $3, true)
        "#,
    )
    .bind(id)
    .bind(email)
    .bind(slug)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn admin_routes_enforce_master_admin_auth_via_auth_resolver() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };

    let master_id = seed_master_admin(&pool).await?;
    let demoted_id = Uuid::new_v4();
    let regular_id = Uuid::new_v4();
    let blocked_id = Uuid::new_v4();
    let master_api_key = Uuid::new_v4();

    // Insert demoted master admin into PG ("isMasterAdmin" = false) to verify live DB check!
    sqlx::query(
        r#"
        INSERT INTO "User" ("_id", "createdAt", "updatedAt", "version", "email", "slug", "isMasterAdmin")
        VALUES ($1, NOW(), NOW(), 1, 'demoted@example.com', 'demoted-user', false)
        "#,
    )
    .bind(demoted_id)
    .execute(&pool)
    .await?;

    let auth = Arc::new(InMemoryAuthResolver::new("admin-jwt-secret"));
    auth.block_user(blocked_id.to_string());
    auth.set_master_api_key(master_api_key, Some(master_id.to_string()));

    let exp = Some((Utc::now() + ChronoDuration::hours(1)).timestamp());
    let master_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        session_id: Some("sess-master".to_string()),
        is_master_admin: true,
        exp,
    })?;
    let demoted_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: demoted_id.to_string(),
        session_id: Some("sess-demoted".to_string()),
        is_master_admin: true,
        exp,
    })?;
    let regular_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: regular_id.to_string(),
        session_id: Some("sess-regular".to_string()),
        is_master_admin: false,
        exp,
    })?;
    let blocked_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: blocked_id.to_string(),
        session_id: Some("sess-blocked".to_string()),
        is_master_admin: true,
        exp,
    })?;

    let state = base_admin_state(pool)
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
        .with_pg_installation_health(HealthThresholds::default());
    let router = build_admin_router(state);

    let master_bearer = format!("Bearer {master_jwt}");
    let master_cookie = format!("user-token={master_jwt}");
    let demoted_bearer = format!("Bearer {demoted_jwt}");
    let regular_bearer = format!("Bearer {regular_jwt}");
    let blocked_bearer = format!("Bearer {blocked_jwt}");
    let api_key_str = master_api_key.to_string();

    for path in [
        "/api/admin/health",
        "/api/admin/log-level",
        "/api/admin/configuration",
        "/api/admin/self-monitoring",
    ] {
        // Anonymous -> 401
        let (st, _, _) = send(&router, Method::GET, path, &[], None).await?;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "anonymous {path}");

        // Invalid token -> 401
        let (st, _, _) = send(
            &router,
            Method::GET,
            path,
            &[("authorization", "Bearer invalid-jwt")],
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "invalid {path}");

        // Blocked master admin -> 401
        let (st, _, _) = send(
            &router,
            Method::GET,
            path,
            &[("authorization", blocked_bearer.as_str())],
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "blocked {path}");

        // Non-master-admin user -> 422 (NotAuthorizedException)
        let (st, _, _) = send(
            &router,
            Method::GET,
            path,
            &[("authorization", regular_bearer.as_str())],
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "regular user {path}");

        // Demoted master admin (PG isMasterAdmin=false overrides stale JWT claim) -> 422
        let (st, _, _) = send(
            &router,
            Method::GET,
            path,
            &[("authorization", demoted_bearer.as_str())],
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "demoted admin {path}");

        // Real master admin via Bearer -> 200
        let (st, _, _) = send(
            &router,
            Method::GET,
            path,
            &[("authorization", master_bearer.as_str())],
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "master bearer {path}");

        // Real master admin via user-token cookie -> 200
        let (st, _, _) = send(
            &router,
            Method::GET,
            path,
            &[("cookie", master_cookie.as_str())],
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "master cookie {path}");
    }

    // Master API key is accepted on read-only /api/admin/health (200) and refused on session-only routes (401).
    let (st, _, _) = send(
        &router,
        Method::GET,
        "/api/admin/health",
        &[("apikey", api_key_str.as_str())],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    for session_only in [
        "/api/admin/log-level",
        "/api/admin/configuration",
        "/api/admin/self-monitoring",
    ] {
        let (st, _, _) = send(
            &router,
            Method::GET,
            session_only,
            &[("apikey", api_key_str.as_str())],
            None,
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::UNAUTHORIZED,
            "master API key refused on {session_only}"
        );
    }

    Ok(())
}

/// Regression test for #16093: master-admin middleware fails closed on deleted accounts,
/// non-UUID user IDs, and PostgreSQL lookup errors, and shares `ou-base-api`'s
/// cookie-before-Bearer + percent-decoding token extraction.
#[tokio::test]
async fn master_admin_auth_fails_closed_and_unifies_token_extraction() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };

    let master_id = seed_master_admin(&pool).await?;
    let deleted_master_id = seed_master_admin(&pool).await?;
    sqlx::query(r#"UPDATE "User" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(deleted_master_id)
        .execute(&pool)
        .await?;

    let auth = Arc::new(InMemoryAuthResolver::new("admin-fail-closed-secret"));
    let exp = Some((Utc::now() + ChronoDuration::hours(1)).timestamp());
    let master_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        session_id: Some("sess-live-master".to_string()),
        is_master_admin: true,
        exp,
    })?;
    let deleted_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: deleted_master_id.to_string(),
        session_id: Some("sess-deleted-master".to_string()),
        is_master_admin: true,
        exp,
    })?;
    let nonexistent_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: Uuid::new_v4().to_string(),
        session_id: Some("sess-missing-master".to_string()),
        is_master_admin: true,
        exp,
    })?;
    let non_uuid_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: "not-a-valid-uuid".to_string(),
        session_id: Some("sess-bad-uuid".to_string()),
        is_master_admin: true,
        exp,
    })?;

    let state = base_admin_state(pool.clone())
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
        .with_pg_installation_health(HealthThresholds::default());
    let router = build_admin_router(state);

    // 1. Soft-deleted master admin with valid unexpired JWT -> 422 NotAuthorized (never fail-open).
    let (st, _, _) = send(
        &router,
        Method::GET,
        "/api/admin/configuration",
        &[("authorization", &format!("Bearer {deleted_jwt}"))],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 2. Nonexistent master admin UUID -> 422 NotAuthorized.
    let (st, _, _) = send(
        &router,
        Method::GET,
        "/api/admin/configuration",
        &[("authorization", &format!("Bearer {nonexistent_jwt}"))],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 3. Invalid non-UUID user_id with live pool -> 422 NotAuthorized.
    let (st, _, _) = send(
        &router,
        Method::GET,
        "/api/admin/configuration",
        &[("authorization", &format!("Bearer {non_uuid_jwt}"))],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 4. Cookie-before-Bearer precedence matches Node `UserMiddleware` & `ou-base-api`:
    //    - Valid `user-token` cookie wins over an invalid `Authorization: Bearer` header -> 200.
    let master_cookie = format!("user-token={master_jwt}");
    let (st, _, _) = send(
        &router,
        Method::GET,
        "/api/admin/configuration",
        &[
            ("cookie", master_cookie.as_str()),
            ("authorization", "Bearer invalid-token"),
        ],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    //    - Invalid `user-token` cookie takes precedence over a valid Bearer header -> 401.
    let master_bearer = format!("Bearer {master_jwt}");
    let (st, _, _) = send(
        &router,
        Method::GET,
        "/api/admin/configuration",
        &[
            ("cookie", "user-token=invalid-cookie-token"),
            ("authorization", master_bearer.as_str()),
        ],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    //    - Empty `user-token=` cookie falls through to valid Bearer header -> 200.
    let (st, _, _) = send(
        &router,
        Method::GET,
        "/api/admin/configuration",
        &[
            ("cookie", "user-token="),
            ("authorization", master_bearer.as_str()),
        ],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 5. Percent-encoded `user-token` cookie decodes properly -> 200.
    let encoded_cookie = format!("user-token={}", master_jwt.replace('.', "%2E"));
    let (st, _, _) = send(
        &router,
        Method::GET,
        "/api/admin/configuration",
        &[("cookie", encoded_cookie.as_str())],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 6. Unreachable/closed PostgreSQL pool fails closed with 500 Internal Server Error.
    pool.close().await;
    let (st, _, _) = send(
        &router,
        Method::GET,
        "/api/admin/configuration",
        &[("authorization", master_bearer.as_str())],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    Ok(())
}

#[tokio::test]
async fn metrics_probe_scheduling_reads_live_postgres_and_valkey() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };

    let project_id = Uuid::new_v4();
    let status_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let probe_connected = Uuid::new_v4();
    let probe_disconnected = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug") VALUES ($1, NOW(), NOW(), 1, 'Sched Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("sched-{}", &project_id.simple().to_string()[..8]))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "color", "priority") VALUES ($1, NOW(), NOW(), 1, $2, 'Operational', 'operational', '#00ff00', 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId") VALUES ($1, NOW(), NOW(), 1, $2, 'API', 'api', 'Website', $3)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(status_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO "Probe" ("_id", "createdAt", "updatedAt", "version", "key", "name", "slug", "probeVersion", "isGlobalProbe", "connectionStatus", "lastAlive")
        VALUES ($1, NOW(), NOW(), 1, 'k1', 'Probe-US', 'probe-us', '18.7.0', true, 'connected', NOW()),
               ($2, NOW(), NOW(), 1, 'k2', 'Probe-EU', 'probe-eu', '18.7.0', true, 'disconnected', NOW() - INTERVAL '10 minutes')
        "#,
    )
    .bind(probe_connected)
    .bind(probe_disconnected)
    .execute(&pool)
    .await?;

    // 2 overdue enabled MonitorProbes (15s and 45s overdue) + 1 recently pinged MonitorProbe.
    sqlx::query(
        r#"
        INSERT INTO "MonitorProbe" ("_id", "createdAt", "updatedAt", "version", "projectId", "probeId", "monitorId", "isEnabled", "nextPingAt", "lastPingAt")
        VALUES ($1, NOW(), NOW(), 1, $4, $5, $7, true, NOW() - INTERVAL '15 seconds', NOW() - INTERVAL '2 minutes'),
               ($2, NOW(), NOW(), 1, $4, $6, $7, true, NOW() - INTERVAL '45 seconds', NOW() - INTERVAL '3 minutes'),
               ($3, NOW(), NOW(), 1, $4, $5, $7, true, NOW() + INTERVAL '60 seconds', NOW() - INTERVAL '10 seconds')
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(probe_connected)
    .bind(probe_disconnected)
    .bind(monitor_id)
    .execute(&pool)
    .await?;

    // Two App replicas' views as each writes them into the hash (Node's
    // `ProbeSchedulingMetricsSnapshot`), one written a minute ago by a replica that
    // stopped, and a field that is no view at all.
    let cache_key = format!("test-admin-probe-sched:{}", Uuid::new_v4().simple());
    let now_ms = Utc::now().timestamp_millis();
    let lane = |running: u64, waiting: u64, slots: u64, refused: u64, p95: f64| {
        json!({
            "running": running,
            "waiting": waiting,
            "maxConcurrentRequests": slots,
            "slotWaitMs": { "count": 4, "mean": p95 / 2.0, "p50": p95 / 2.0, "p95": p95, "p99": p95, "max": p95 },
            "refused": refused,
            "refusedQueueFull": refused,
            "refusedWaitedTooLong": 0,
            "reconnectsAsked": 0
        })
    };
    let summary = |p50: f64, p95: f64, max: f64| json!({ "count": 3, "mean": p50, "p50": p50, "p95": p95, "p99": max, "max": max });
    let view = |replica: &str, at: i64, work: Value, handed_out: u64| {
        json!({
            "replica": replica,
            "at": at,
            "windowSeconds": 60,
            "lanes": {
                "work": work,
                "monitor-list": lane(1, 0, 32, 2, 4.0),
                "network-devices": lane(0, 0, 0, 0, 0.0),
                "monitor-tests": lane(0, 1, 16, 0, 0.0)
            },
            "monitorsHandedOut": handed_out,
            "dispatchLagSeconds": summary(14.0, 40.0, 45.0),
            "monitorsLateByAnInterval": 1,
            "monitorTestsHandedOut": 2,
            "monitorTestWaitSeconds": summary(1.0, 5.0, 5.0),
            "refusalEpisodes": []
        })
    };
    let ttl = Duration::from_secs(60);
    for (field, written) in [
        (
            "app-1:7",
            view("app-1:7", now_ms - 5_000, lane(2, 3, 16, 1, 12.5), 7),
        ),
        (
            "app-2:9",
            view("app-2:9", now_ms - 1_000, lane(1, 0, 16, 0, 30.0), 5),
        ),
        (
            "app-3:4",
            view("app-3:4", now_ms - 60_000, lane(9, 9, 9, 9, 99.0), 99),
        ),
    ] {
        valkey
            .hash_set_with_expiry(&cache_key, field, &written.to_string(), ttl)
            .await?;
    }
    valkey
        .hash_set_with_expiry(&cache_key, "garbage", "not a view", ttl)
        .await?;

    let state = base_admin_state(pool)
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
        .with_probe_scheduling_cache_key(cache_key.clone());
    let router = build_admin_router(state);

    // Unauthenticated call succeeds (matching Node /metrics/probe-scheduling).
    let (status, _, body) =
        send(&router, Method::GET, "/metrics/probe-scheduling", &[], None).await?;
    let left = valkey.hash_entries(&cache_key).await?;
    let _ = valkey.delete(&cache_key).await;

    assert_eq!(status, StatusCode::OK, "body={body}");
    assert_eq!(body["fleetWide"], true);
    assert_eq!(body["replicasReporting"], 2);
    assert_eq!(body["windowSeconds"], 60);
    assert_eq!(body["probesTotal"], 2);
    assert_eq!(body["probesConnected"], 1);
    assert_eq!(body["monitorProbesEnabled"], 3);
    assert_eq!(body["overdueMonitorProbes"], 2);
    // The requests waiting for a slot, as Node counts them: 3 on one replica. The 2 checks
    // due that no probe was handed yet are counted beside it.
    assert_eq!(body["queueDepth"], 3);
    assert_eq!(body["running"], 2 + 1 + 1 + 1);
    assert_eq!(body["slots"], 32);
    assert_eq!(body["slotWaitP95Ms"], 30.0);
    assert_eq!(body["refusalsPerMinute"], 1 + 2 + 2);
    assert_eq!(body["monitorListSlots"], 64);
    assert_eq!(body["monitorTestQueueDepth"], 2);
    assert_eq!(body["monitorTestSlots"], 32);
    assert_eq!(body["monitorsHandedOutPerMinute"], 12);
    assert_eq!(body["dispatchLagP50Seconds"], 14.0);
    assert_eq!(body["dispatchLagP95Seconds"], 40.0);
    assert_eq!(body["dispatchLagMaxSeconds"], 45.0);
    assert_eq!(body["monitorsLateByAnIntervalPerMinute"], 2);
    assert_eq!(body["monitorTestsHandedOutPerMinute"], 4);
    assert_eq!(body["monitorTestWaitP95Seconds"], 5.0);
    // The busiest replica first; no replica is named.
    assert_eq!(body["replicas"][0]["queueDepth"], 3);
    assert_eq!(body["replicas"][0]["monitorsHandedOutLastMinute"], 7);
    assert_eq!(body["replicas"][1]["queueDepth"], 0);
    assert!(!body.to_string().contains("app-1"), "body={body}");
    // The stopped replica's view and the field that was no view are taken out.
    let mut kept: Vec<&String> = left.keys().collect();
    kept.sort();
    assert_eq!(kept, vec!["app-1:7", "app-2:9"]);
    Ok(())
}

#[tokio::test]
async fn admin_health_and_status_health_evaluate_live_datastores_and_queues() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    let Some(clickhouse) = connect_clickhouse()? else {
        return Ok(());
    };

    let jobs = PgJobQueue::new(pool.clone());
    jobs.ensure_schema().await?;

    let master_id = seed_master_admin(&pool).await?;
    let auth = Arc::new(InMemoryAuthResolver::new("health-jwt-secret"));
    let master_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        session_id: Some("sess-h".to_string()),
        is_master_admin: true,
        exp: Some((Utc::now() + ChronoDuration::hours(1)).timestamp()),
    })?;
    let auth_hdr = format!("Bearer {master_jwt}");

    let thresholds = HealthThresholds {
        queue_backlog: 1,
        queue_job_failures: 10,
        disk_warn_free_percent: 0.01,
        disk_fix_free_percent: 0.001,
    };

    // 1. Healthy baseline: PG + ClickHouse + Valkey all reachable, 0 queued jobs -> healthy / 200 ok!
    let make_router = |ch: Arc<ClickHouseClient>| {
        build_admin_router(
            base_admin_state(pool.clone())
                .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
                .with_clickhouse(ch)
                .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
                .with_pg_installation_health(thresholds.clone()),
        )
    };

    let router = make_router(Arc::clone(&clickhouse));
    let (sh_status, _, sh_body) = send(&router, Method::GET, "/status/health", &[], None).await?;
    assert_eq!(sh_status, StatusCode::OK, "expected 200 ok, got {sh_body}");
    assert_eq!(sh_body["status"], "ok");

    let (ah_status, _, ah_body) = send(
        &router,
        Method::GET,
        "/api/admin/health",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(ah_status, StatusCode::OK);
    assert_eq!(ah_body["postgres"]["reachable"], true);
    assert_eq!(ah_body["clickhouse"]["reachable"], true);
    assert_eq!(ah_body["valkey"]["reachable"], true);
    assert_eq!(ah_body["queues"]["tablePresent"], true);
    assert!(ah_body["system"]["cpuCount"].as_u64().unwrap_or(0) >= 1);

    // The answer is OneUptime Health's (`InstallationHealthAnswer`): every check
    // is said as made or not, each by its catalogue id, and nothing is found -
    // but that nothing limits the memory of the Valkey every test shares,
    // where that is so, which is worth a look.
    let found: Vec<&str> = ah_body["findings"]
        .as_array()
        .ok_or("expected findings")?
        .iter()
        .filter_map(|finding| finding["id"].as_str())
        .collect();
    let is_unlimited = found == ["valkey-memory"];
    assert!(is_unlimited || found.is_empty(), "{ah_body}");
    assert_eq!(
        ah_body["status"],
        if is_unlimited { "degraded" } else { "healthy" }
    );
    assert_eq!(ah_body["addressProof"], Value::Null);
    let checked: Vec<&str> = ah_body["checked"]
        .as_array()
        .ok_or("expected checked")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for check in [
        "postgres",
        "clickhouse",
        "valkey",
        "migrations",
        "clickhouse-disk",
        "queues",
        "queue-workers",
        "queue-job-failures",
        "global-probes",
        "tls-certificates",
        "postgres-health",
        "clickhouse-health",
        "valkey-health",
        "receiving",
        "own-checks",
        "global-runners",
        "clocks",
    ] {
        assert!(
            checked.contains(&check),
            "expected {check} checked: {ah_body}"
        );
    }
    let unchecked = ah_body["unchecked"]
        .as_array()
        .ok_or("expected unchecked")?;
    // A state wired with no reader of the server setup checklist says so.
    assert!(unchecked.iter().any(|u| u["check"] == "server-setup"
        && u["words"] == "Could not be checked: {{error}}"
        && u["sentence"] == "Could not be checked: this process reads no server setup checklist"
        && u["title"].as_str().is_some_and(|t| !t.is_empty())));
    assert!(unchecked
        .iter()
        .all(|u| !checked.contains(&u["check"].as_str().unwrap_or_default())));
    // The queues are in PostgreSQL (#14694): there is no queue Valkey, so it is
    // neither said to be checked nor listed as a check this release does not make.
    assert!(!checked.contains(&"queue-valkey"), "{ah_body}");
    assert!(
        unchecked.iter().all(|u| u["check"] != "queue-valkey"),
        "{ah_body}"
    );
    assert_eq!(ah_body["version"]["current"], ou_config::BUILD_VERSION);
    assert_eq!(ah_body["installKind"], "unknown");
    assert!(ah_body["products"]["switchableCount"].as_u64().unwrap_or(0) > 0);
    assert_eq!(ah_body["areScheduledBackupsOn"], false);
    assert_eq!(ah_body["leftInValkey"], json!([]));

    // 2. The workers are behind on two queues: each is a finding of its own, by how long its
    // oldest job has waited, the parts of MonitorIngest as that queue (worth a look). Jobs that
    // came a moment ago are no backlog, however many (the limit of jobs is 1 here).
    jobs.heartbeat_queue_workers(
        &["Workflow", "Runbook", "MonitorIngest"],
        "w-a",
        Some("18.7.0"),
        Duration::from_secs(90),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at")
           VALUES ('Workflow', '{}', 'queued', NOW() - INTERVAL '25 minutes'),
                  ('Workflow', '{}', 'queued', NOW()),
                  ('incoming-email', '{}', 'queued', NOW() - INTERVAL '3 minutes'),
                  ('MonitorIngest', '{}', 'queued', NOW()),
                  ('Runbook', '{}', 'queued', NOW()),
                  ('Runbook', '{}', 'queued', NOW())"#,
    )
    .execute(&pool)
    .await?;
    let router_warn = make_router(Arc::clone(&clickhouse));
    let (ah_status, _, ah_body) = send(
        &router_warn,
        Method::GET,
        "/api/admin/health",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(ah_status, StatusCode::OK);
    assert_eq!(ah_body["status"], "degraded");
    assert_eq!(ah_body["queues"]["queued"], 6);
    assert_eq!(ah_body["queues"]["byQueue"]["MonitorIngest"]["queued"], 2);
    let of_the_queues = |body: &Value| -> Vec<(String, String, String)> {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        body["findings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|finding| text(&finding["id"]).contains("queue-"))
            .map(|finding| {
                (
                    text(&finding["id"]),
                    text(&finding["level"]),
                    text(&finding["sentence"]),
                )
            })
            .collect()
    };
    let is_behind = |queue: &str, level: &str, sentence: &str| {
        (
            format!("queue-backlog-{queue}"),
            level.to_string(),
            sentence.to_string(),
        )
    };
    assert_eq!(
        of_the_queues(&ah_body),
        [
            is_behind(
                "Workflow",
                "warn",
                "The oldest job in the Workflow queue has waited 25 minutes (2 waiting), so the workers are behind."
            ),
            is_behind(
                "MonitorIngest",
                "warn",
                "The oldest job in the MonitorIngest queue has waited 3 minutes (2 waiting), so the workers are behind."
            ),
        ],
        "{ah_body}"
    );
    let backlog = ah_body["findings"]
        .as_array()
        .and_then(|f| f.iter().find(|f| f["id"] == "queue-backlog-Workflow"))
        .ok_or("expected the Workflow queue's finding")?;
    assert_eq!(backlog["title"], "Background jobs");
    assert_eq!(backlog["values"]["queue"], "Workflow");
    // This server's app runs the background jobs itself, and the install could not be told.
    assert!(
        backlog["fixSentence"]
            .as_str()
            .is_some_and(|fix| !fix.is_empty() && !fix.contains("{{")),
        "{backlog}"
    );
    // Warn does not fail external /status/health (matches Node judgeStatusHealth).
    let (sh_status, _, sh_body) =
        send(&router_warn, Method::GET, "/status/health", &[], None).await?;
    assert_eq!(sh_status, StatusCode::OK);
    assert_eq!(sh_body["status"], "ok");

    // 3. Jobs that have waited an hour are something to fix, and /status/health says so; a
    // queue in which jobs wait and that no server works is named.
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at")
           VALUES ('Workflow', '{}', 'queued', NOW() - INTERVAL '61 minutes'),
                  ('AIInvestigation', '{}', 'queued', NOW())"#,
    )
    .execute(&pool)
    .await?;
    let router_more = make_router(Arc::clone(&clickhouse));
    let (_, _, ah_body) = send(
        &router_more,
        Method::GET,
        "/api/admin/health",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    let found = of_the_queues(&ah_body);
    assert_eq!(
        found.first(),
        Some(&is_behind(
            "Workflow",
            "fix",
            "The oldest job in the Workflow queue has waited 1 hour (3 waiting), so the workers are behind."
        )),
        "{ah_body}"
    );
    assert!(
        found.contains(&(
            "no-queue-workers".to_string(),
            "warn".to_string(),
            "No server takes jobs from these queues: AIInvestigation. Their jobs wait, and none runs."
                .to_string()
        )),
        "{ah_body}"
    );
    let (sh_status, _, sh_body) =
        send(&router_more, Method::GET, "/status/health", &[], None).await?;
    assert_eq!(sh_status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(sh_body["status"], "degraded");
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(&pool)
        .await?;

    // 4. Unreachable ClickHouse -> clickhouse-unreachable Fix finding!
    let mut bad_ch_cfg = ClickHouseConfig::new("http://127.0.0.1:1");
    bad_ch_cfg.request_timeout = Duration::from_millis(500);
    let bad_ch = Arc::new(ClickHouseClient::new(bad_ch_cfg)?);
    let router_bad_ch = make_router(bad_ch);
    let (_, _, bad_ch_body) = send(
        &router_bad_ch,
        Method::GET,
        "/api/admin/health",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(bad_ch_body["clickhouse"]["reachable"], false);
    assert_eq!(bad_ch_body["status"], "unhealthy");
    let ch_finding = bad_ch_body["findings"]
        .as_array()
        .and_then(|arr| arr.iter().find(|f| f["id"] == "clickhouse"))
        .ok_or("expected clickhouse finding")?;
    assert_eq!(ch_finding["level"], "fix");
    // It says why, with the error's first line, as Node's doctor said it.
    let sentence = ch_finding["sentence"].as_str().unwrap_or_default();
    assert!(
        sentence.starts_with(
            "ClickHouse refused the connection: nothing listens at the address OneUptime connects to ("
        ),
        "{sentence}"
    );
    assert!(sentence.contains("Connection refused"), "{sentence}");
    assert_eq!(ch_finding["adminPath"], "/admin/health/clickhouse");
    // ClickHouse's disks are not read while it does not answer.
    assert!(bad_ch_body["unchecked"]
        .as_array()
        .is_some_and(|u| u.iter().any(|u| u["check"] == "clickhouse-disk"
            && u["sentence"] == "Could not be checked, as ClickHouse does not answer.")));
    let (sh_status, _, sh_body) =
        send(&router_bad_ch, Method::GET, "/status/health", &[], None).await?;
    assert_eq!(sh_status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(sh_body["status"], "degraded");

    // 5. A database a newer release migrated: its migrations newer than this
    // release's newest count, one it dropped long ago does not, and the
    // release that migrated it is named (`readSchemaMigrationsAhead`).
    sqlx::query(
        r#"INSERT INTO "migrations" ("timestamp", "name")
           VALUES (9999999999990, 'FromANewerRelease9999999999990'),
                  (1500000000000, 'DroppedLongAgo1500000000000')"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataMigrations" ("_id", "name", "executed", "executedAt", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), 'MigratedBy:9999999999990:19.0.0', true, '2026-12-01T10:00:00Z', NOW(), NOW(), 1)"#,
    )
    .execute(&pool)
    .await?;
    let (_, _, ahead_body) = send(
        &make_router(Arc::clone(&clickhouse)),
        Method::GET,
        "/api/admin/health",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    let ahead = ahead_body["findings"]
        .as_array()
        .and_then(|arr| arr.iter().find(|f| f["id"] == "database-newer-than-app"))
        .ok_or("expected database-newer-than-app")?;
    assert_eq!(ahead["values"]["migrations"], "1 migration");
    assert_eq!(ahead["values"]["version"], "19.0.0");
    assert!(
        ahead["sentence"]
            .as_str()
            .is_some_and(|s| s.contains("19.0.0")),
        "{ahead}"
    );

    // 5b. A data migration still pending, whose run failed: to fix, with
    // its name and its error, scrubbed as it is read; offered to run again
    // only where this server applies the migrations as it starts
    // (`migrationFindings`, `InstallationHealthFindingActions`).
    let (_, data_shipped) = ou_admin::migration_status::shipped_migrations();
    let pending_name = data_shipped.first().ok_or("no data migration shipped")?;
    sqlx::query(r#"DELETE FROM "DataMigrations" WHERE "name" = $1"#)
        .bind(pending_name)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "MigrationFailure"
             ("migrationName", "migrationType", "errorMessage", "attemptedAt", "version", "createdAt", "updatedAt")
           VALUES ($1, 'DataMigration', 'boom: password=hunter2', '2026-12-02T08:30:00Z', 1, NOW(), NOW()),
                  ('ApplyTheProbeKey', 'StartupMigration', '', '2026-12-02T09:00:00Z', 1, NOW(), NOW())"#,
    )
    .bind(pending_name)
    .execute(&pool)
    .await?;
    let failed_finding = |body: &Value, id: &str| -> Option<Value> {
        body["findings"]
            .as_array()
            .and_then(|arr| arr.iter().find(|f| f["id"] == id))
            .cloned()
    };
    let (_, _, failed_body) = send(
        &make_router(Arc::clone(&clickhouse)),
        Method::GET,
        "/api/admin/health",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    let failed =
        failed_finding(&failed_body, "migration-failed").ok_or("expected migration-failed")?;
    assert_eq!(failed["level"], "fix");
    assert_eq!(failed["values"]["name"], pending_name.as_str());
    assert_eq!(failed["values"]["reason"], "boom: password = [REDACTED]");
    assert_eq!(failed["values"]["time"], "2026-12-02 08:30 UTC");
    assert_eq!(failed["adminPath"], "/admin/health/migrations");
    assert!(failed.get("action").is_none(), "{failed}");
    assert!(failed_finding(&failed_body, "migrations-pending").is_none());
    let startup = failed_finding(&failed_body, "startup-migration-failed")
        .ok_or("expected startup-migration-failed")?;
    assert_eq!(startup["level"], "fix");
    assert_eq!(startup["values"]["name"], "ApplyTheProbeKey");
    assert_eq!(startup["values"]["reason"], "no error was recorded");
    assert_eq!(startup["times"]["time"], "2026-12-02T09:00:00.000Z");
    let applying = build_admin_router(
        base_admin_state(pool.clone())
            .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
            .with_clickhouse(Arc::clone(&clickhouse))
            .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
            .with_migrations_runner(ou_admin::health_actions::MigrationsRunner::new(|| {
                Box::pin(async { Ok(String::new()) })
            }))
            .with_pg_installation_health(thresholds.clone()),
    );
    let (_, _, offered_body) = send(
        &applying,
        Method::GET,
        "/api/admin/health",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    let offered =
        failed_finding(&offered_body, "migration-failed").ok_or("expected migration-failed")?;
    assert_eq!(offered["action"]["kind"], "rerun-pending-migrations");
    // Applied again, nothing is pending, and its failure is history.
    sqlx::query(
        r#"INSERT INTO "DataMigrations" ("_id", "name", "executed", "executedAt", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, true, NOW(), NOW(), NOW(), 1)"#,
    )
    .bind(pending_name)
    .execute(&pool)
    .await?;
    sqlx::query(r#"DELETE FROM "MigrationFailure" WHERE "migrationType" = 'StartupMigration'"#)
        .execute(&pool)
        .await?;

    // 6. The update check saw a newer release: the answer says so, worth a look.
    sqlx::query(r#"UPDATE "GlobalConfig" SET "latestReleaseVersion" = '99.0.0'"#)
        .execute(&pool)
        .await?;
    let (_, _, update_body) = send(
        &make_router(Arc::clone(&clickhouse)),
        Method::GET,
        "/api/admin/health",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(update_body["version"]["latest"], "99.0.0");
    assert_eq!(update_body["version"]["isUpdateAvailable"], true);
    let update = update_body["findings"]
        .as_array()
        .and_then(|arr| arr.iter().find(|f| f["id"] == "update-available"))
        .ok_or("expected update-available")?;
    assert_eq!(update["level"], "warn");
    assert_eq!(update["values"]["latest"], "99.0.0");
    assert!(update_body["checked"]
        .as_array()
        .is_some_and(|c| c.iter().any(|c| c == "version")));

    Ok(())
}

#[tokio::test]
async fn admin_log_level_configuration_and_self_monitoring_end_to_end() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };

    let master_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO "User" ("_id", "createdAt", "updatedAt", "version", "email", "slug", "name", "isMasterAdmin")
        VALUES ($1, NOW(), NOW(), 1, 'root@example.com', 'master-operator', 'Master Operator', true)
        "#,
    )
    .bind(master_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO "Probe" ("_id", "createdAt", "updatedAt", "version", "key", "name", "slug", "probeVersion", "isGlobalProbe", "connectionStatus", "lastAlive")
        VALUES ($1, NOW(), NOW(), 1, 'gk1', 'Global-1', 'global-1', '18.7.0', true, 'connected', NOW())
        "#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    let auth = Arc::new(InMemoryAuthResolver::new("cfg-jwt-secret"));
    let master_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        session_id: Some("sess-cfg".to_string()),
        is_master_admin: true,
        exp: Some((Utc::now() + ChronoDuration::hours(1)).timestamp()),
    })?;
    let auth_hdr = format!("Bearer {master_jwt}");

    // Prepare redacted EnvSource with real secrets & placeholders.
    let mut env = EnvSource::new();
    env.set("HOST", "status.acme.io");
    env.set("LOG_LEVEL", "INFO");
    env.set("ONEUPTIME_SECRET", "ultra-secret-cluster-key-999");
    env.set("DATABASE_PASSWORD", "db-super-secret-888");
    env.set("ENCRYPTION_SECRET", "please-change-this");
    env.set(
        "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
        "https://oteluser:otelpass123@otel.acme.io/v1",
    );

    // The logs of an app process configured at INFO, which the raises reach.
    let (logs, _filter) = LogLevelSwitch::new("info");
    let log_prefix = format!("test-log-lvl-{}-", Uuid::new_v4().simple());
    let controller = Arc::new(
        DynamicLogLevelController::new("INFO", vec!["app"], RaisedLogsOf::Switch(logs.clone()))
            .with_key_prefix(log_prefix.clone()),
    );

    let state = base_admin_state(pool.clone())
        .with_record_service(record_service(&pool, "enc-secret")?)
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
        .with_config_snapshot(AdminConfigSnapshot::from_env(&env))
        .with_log_level_controller(Arc::clone(&controller));
    let router = build_admin_router(state);

    // --- 1. /api/admin/log-level ---
    let (st, _, body) = send(
        &router,
        Method::GET,
        "/api/admin/log-level",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["currentLevel"], "INFO");
    assert_eq!(body["raises"], json!([]));

    // What can be no raise, and what is no service to end one of, is refused with what to correct.
    let raise = "/api/admin/log-level";
    let end = "/api/admin/log-level/end";
    let service = "Choose which services to raise the log level of: one of app, ";
    let ended = "Choose which services to end the raised log level of: one of app, ";
    let level = "Choose the level to raise the log level to: DEBUG, INFO or WARN.";
    let minutes = "Choose how long the log level stays raised: from 1 to 240 minutes.";
    for (path, refused, sentence) in [
        (
            raise,
            json!({ "service": "elsewhere", "level": "DEBUG" }),
            service,
        ),
        (raise, json!({ "service": 7, "level": "DEBUG" }), service),
        (raise, json!({}), level),
        (raise, json!({ "level": "TRACE", "minutes": 15 }), level),
        (raise, json!({ "level": "DEBUG", "minutes": 0 }), minutes),
        (raise, json!({ "level": "DEBUG", "minutes": 241 }), minutes),
        (raise, json!({ "level": "DEBUG", "minutes": "15" }), minutes),
        (end, json!({ "service": "elsewhere" }), ended),
    ] {
        let headers = [("authorization", auth_hdr.as_str())];
        let sent = Some(refused.clone());
        let (st, _, body) = send(&router, Method::POST, path, &headers, sent).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{path} {refused}");
        let said = body["error"].as_str().unwrap_or_default();
        assert!(said.starts_with(sentence), "{path} {refused}: {said}");
    }

    // Raise app log level to DEBUG for 15 minutes.
    let (st, _, body) = send(
        &router,
        Method::POST,
        "/api/admin/log-level",
        &[("authorization", auth_hdr.as_str())],
        Some(json!({ "service": "app", "level": "DEBUG", "minutes": 15 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "raise failed: {body}");
    assert_eq!(body["currentLevel"], "DEBUG");
    assert_eq!(body["raise"]["service"], "app");
    assert_eq!(body["raise"]["level"], "DEBUG");
    assert_eq!(controller.current_filter(), LevelFilter::DEBUG);
    // This process logs at DEBUG now, and every other one reads the raise as Node keeps it.
    assert_eq!(logs.current_level(), LevelFilter::DEBUG);
    let stored = valkey
        .get(&format!("{log_prefix}app"))
        .await?
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|value| RaisedLogLevel::parse(&value));
    assert_eq!(
        stored
            .as_ref()
            .map(|raise| (raise.service.as_str(), raise.level.as_str())),
        Some(("app", "DEBUG"))
    );
    assert_eq!(
        stored.and_then(|raise| raise.raised_by_user_id),
        Some(master_id.to_string())
    );

    // A raise for the workers is kept for them, and this app process logs as it did.
    let (st, _, body) = send(
        &router,
        Method::POST,
        "/api/admin/log-level",
        &[("authorization", auth_hdr.as_str())],
        Some(json!({ "service": "worker", "level": "WARN", "minutes": 5 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "raise failed: {body}");
    assert_eq!(body["currentLevel"], "DEBUG");
    let (st, _, body) = send(
        &router,
        Method::GET,
        "/api/admin/log-level",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let services: Vec<&str> = body["raises"]
        .as_array()
        .map(|raises| {
            raises
                .iter()
                .filter_map(|raise| raise["service"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(services, vec!["app", "worker"]);
    let (st, _, _) = send(
        &router,
        Method::POST,
        "/api/admin/log-level/end",
        &[("authorization", auth_hdr.as_str())],
        Some(json!({ "service": "worker" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // End the raise -> reverts to INFO and cleans up Valkey key!
    let (st, _, body) = send(
        &router,
        Method::POST,
        "/api/admin/log-level/end",
        &[("authorization", auth_hdr.as_str())],
        Some(json!({ "service": "app" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["currentLevel"], "INFO");
    assert_eq!(body["ended"]["service"], "app");
    assert_eq!(controller.current_filter(), LevelFilter::INFO);
    assert_eq!(logs.current_level(), LevelFilter::INFO);
    assert_eq!(valkey.get(&format!("{log_prefix}app")).await?, None);
    let _ = valkey.delete(&format!("{log_prefix}app")).await;
    let _ = valkey.delete(&format!("{log_prefix}worker")).await;

    // --- 2. /api/admin/configuration ---
    let (st, raw_text, cfg_body) = send(
        &router,
        Method::GET,
        "/api/admin/configuration",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    // Zero plaintext secrets anywhere in the response!
    assert!(!raw_text.contains("ultra-secret-cluster-key-999"));
    assert!(!raw_text.contains("db-super-secret-888"));
    assert!(!raw_text.contains("otelpass123"));
    assert!(!raw_text.contains("please-change-this"));

    // Read as the Admin Dashboard reads it (`fetchConfiguration`): Node's
    // `ConfigurationAnswer`, `settings` a list, every key of each row there
    // (#15575).
    for key in ["installKind", "copyAsConfigEnv", "copyAsValuesYaml"] {
        assert!(cfg_body[key].is_string(), "{key}: {cfg_body}");
    }
    assert!(cfg_body["hasRoles"].is_boolean(), "{cfg_body}");
    let groups = cfg_body["groups"].as_array().ok_or("missing groups")?;
    assert!(groups
        .iter()
        .all(|group| group["id"].is_string() && group["title"].is_string()));
    let rows = cfg_body["settings"]
        .as_array()
        .ok_or("settings is not a list")?;
    assert!(rows.len() > 500, "{}", rows.len());
    for row in rows {
        for key in [
            "name",
            "group",
            "description",
            "takes",
            "isSecret",
            "value",
            "secretState",
            "defaultValue",
            "source",
            "readFrom",
            "warning",
            "restart",
            "guide",
            "page",
            "isReadOnce",
            "change",
            "roles",
        ] {
            assert!(row.get(key).is_some(), "{key} of {row}");
        }
        assert!(
            groups.iter().any(|group| group["id"] == row["group"]),
            "{row}"
        );
    }
    let find_row = |name: &str| rows.iter().find(|r| r["name"] == name);
    let cluster_row = find_row("ONEUPTIME_SECRET").ok_or("missing ONEUPTIME_SECRET")?;
    assert_eq!(cluster_row["isSecret"], true);
    assert!(cluster_row["value"].is_null());
    assert_eq!(cluster_row["secretState"], "set");

    let enc_row = find_row("ENCRYPTION_SECRET").ok_or("missing ENCRYPTION_SECRET")?;
    assert_eq!(enc_row["isSecret"], true);
    assert!(enc_row["value"].is_null());
    assert_eq!(enc_row["secretState"], "placeholder");
    assert!(enc_row["warning"].is_string());

    // An address's credentials are never said (Node's `withoutCredentials`).
    let otlp_row = find_row("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT").ok_or("missing otlp row")?;
    assert_eq!(otlp_row["value"], "https://***@otel.acme.io/v1");
    let host_row = find_row("HOST").ok_or("missing HOST")?;
    assert_eq!(host_row["value"], "status.acme.io");
    assert_eq!(host_row["source"], "environment");
    assert!(cfg_body["copyAsConfigEnv"]
        .as_str()
        .is_some_and(|copy| copy.contains("HOST=status.acme.io\n")));

    // --- 3. /api/admin/self-monitoring ---
    let (st, _, sm_body) = send(
        &router,
        Method::GET,
        "/api/admin/self-monitoring",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "self-monitoring GET failed: {sm_body}");
    assert_eq!(sm_body["enabled"], false);
    assert_eq!(sm_body["isEnvironmentEndpointSet"], true);

    // Missing `enabled` boolean -> 400 with exact message.
    let (st, _, err_body) = send(
        &router,
        Method::POST,
        "/api/admin/self-monitoring",
        &[("authorization", auth_hdr.as_str())],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(err_body["error"], SELF_MONITORING_ENABLED_REQUIRED_MESSAGE);

    // Toggle self-monitoring ON -> persists in PostgreSQL GlobalConfig.
    let (st, _, sm_on) = send(
        &router,
        Method::POST,
        "/api/admin/self-monitoring",
        &[("authorization", auth_hdr.as_str())],
        Some(json!({ "enabled": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "self-monitoring POST failed: {sm_on}");
    assert_eq!(sm_on["enabled"], true);
    assert_eq!(sm_on["changedBy"], "Master Operator");
    assert!(sm_on["changedAt"].is_string());

    // Verify persisted in PG directly.
    let stored: Option<Value> = sqlx::query_scalar(
        r#"SELECT "selfMonitoring" FROM "GlobalConfig" WHERE "deletedAt" IS NULL LIMIT 1"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        stored.as_ref().and_then(|v| v["enabled"].as_bool()),
        Some(true)
    );

    Ok(())
}

/// Monitor This OneUptime says that no telemetry is taken in where that is stopped
/// (`DISABLE_TELEMETRY_INGESTION`), not where OneUptime's own services send none
/// (`DISABLE_TELEMETRY`), which is how Docker Compose starts them.
#[tokio::test]
async fn monitor_this_oneuptime_says_when_no_telemetry_is_taken_in() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let auth = Arc::new(InMemoryAuthResolver::new("self-monitoring-jwt-secret"));
    let (_, bearer) = signed_in_master_admin(&pool, &auth).await?;
    for (setting, value, stopped) in [
        ("DISABLE_TELEMETRY", "true", false),
        ("DISABLE_TELEMETRY_INGESTION", "true", true),
        ("DISABLE_TELEMETRY_INGESTION", " True ", true),
        ("DISABLE_TELEMETRY_INGESTION", "false", false),
        ("DISABLE_TELEMETRY_INGESTION", "1", false),
        ("DISABLE_TELEMETRY_INGESTION", "", false),
    ] {
        let env = EnvSource::from_pairs([(setting, value)]);
        let router = build_admin_router(
            base_admin_state(pool.clone())
                .with_auth_resolver(auth.clone())
                .with_config_snapshot(AdminConfigSnapshot::from_env(&env))
                .with_health_settings(HealthSettings::from_env(&env, false)),
        );
        let (status, _, answer) = send(
            &router,
            Method::GET,
            "/api/admin/self-monitoring",
            &[("authorization", bearer.as_str())],
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(
            answer["isTelemetryIngestionDisabled"],
            json!(stopped),
            "{setting}={value:?}"
        );
    }
    Ok(())
}

/// The rows of OneUptime Health > Instance Logs of `event_type`, as the Admin Dashboard
/// reads them (`GET /api/admin/health/instance-health-logs`), newest first.
async fn instance_logs_of(
    router: &Router,
    headers: &[(&str, &str)],
    event_type: &str,
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let (st, _, body) = send(
        router,
        Method::GET,
        "/api/admin/health/instance-health-logs",
        headers,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    Ok(body["logs"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|log| log["eventType"] == event_type)
        .collect())
}

/// A master admin, signed in: the `authorization` header of their session.
async fn signed_in_master_admin(
    pool: &PgPool,
    auth: &InMemoryAuthResolver,
) -> Result<(Uuid, String), Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "createdAt", "updatedAt", "version", "email", "slug", "isMasterAdmin")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, true)"#,
    )
    .bind(id)
    .bind(format!("admin-{id}@example.test"))
    .bind(format!("admin-{id}"))
    .execute(pool)
    .await?;
    let token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: id.to_string(),
        session_id: Some(format!("sess-{id}")),
        is_master_admin: true,
        exp: Some((Utc::now() + ChronoDuration::hours(1)).timestamp()),
    })?;
    Ok((id, format!("Bearer {token}")))
}

/// A process of `services` whose raises are kept under `prefix`, recording the raises it
/// sees run out in the Instance Logs of `pool`, as every app process does.
fn raises_process(
    services: Vec<&'static str>,
    prefix: &str,
    pool: &PgPool,
) -> (
    Arc<DynamicLogLevelController>,
    impl Sized, // the layer its logs are filtered through
) {
    let (logs, layer) = LogLevelSwitch::new("info");
    let controller = DynamicLogLevelController::new("INFO", services, RaisedLogsOf::Switch(logs))
        .with_key_prefix(prefix)
        .with_instance_logs(pool.clone());
    (Arc::new(controller), layer)
}

/// What a raised log level writes to OneUptime Health > Instance Logs (#12835, Node's
/// `RaisedLogLevelAudit`), as the Admin Dashboard reads it: who raised which service's
/// level, to what and until when; who ended one early; and a raise that ran out - once
/// whichever processes saw it go, and not at all when it was ended early.
#[tokio::test]
async fn raised_log_levels_are_written_to_instance_logs_once_each() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    let cache = Arc::clone(&valkey) as Arc<dyn CacheBackend>;
    let auth = Arc::new(InMemoryAuthResolver::new("raise-audit-jwt-secret"));
    let (master_id, bearer) = signed_in_master_admin(&pool, &auth).await?;
    let as_master = [("authorization", bearer.as_str())];
    let master = master_id.to_string();

    // The raises and the claims on how they went back, under a prefix of this test's own.
    let prefix = format!("test-raise-audit-{}-", Uuid::new_v4().simple());
    // The app process that serves the Admin Dashboard, and a telemetry writer's.
    let (app, _app_logs) = raises_process(vec!["app", "worker"], &prefix, &pool);
    let (writer, _writer_logs) = raises_process(vec!["telemetry-writer"], &prefix, &pool);
    let router = build_admin_router(
        base_admin_state(pool.clone())
            .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
            .with_cache(Arc::clone(&cache))
            .with_log_level_controller(Arc::clone(&app)),
    );

    // --- A raise: who raised which service's level, to what, and until when. ---
    let (st, _, body) = send(
        &router,
        Method::POST,
        "/api/admin/log-level",
        &as_master,
        Some(json!({ "service": "worker", "level": "DEBUG", "minutes": 15 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let until = body["raise"]["until"]
        .as_str()
        .ok_or("no until")?
        .to_string();
    let raised_at = body["raise"]["raisedAt"].as_str().ok_or("no raisedAt")?;
    let raised = instance_logs_of(&router, &as_master, "LogLevelRaised").await?;
    assert_eq!(raised.len(), 1, "{raised:?}");
    assert_eq!(raised[0]["status"], "Succeeded");
    assert_eq!(
        raised[0]["message"],
        format!("Master admin {master} raised the log level of the worker to DEBUG until {until}. It goes back to LOG_LEVEL by itself then.")
    );
    // The words the page writes in its reader's language, as Node keeps them.
    assert_eq!(
        raised[0]["messageTemplate"],
        "{{who}} raised the log level of {{service}} to {{level}} until {{until}}. It goes back to LOG_LEVEL by itself then."
    );
    assert_eq!(
        raised[0]["messageValues"],
        json!({
            "service": { "translatableTerm": "the worker", "inSentence": true },
            "level": "DEBUG",
            "until": until,
            "who": { "template": "Master admin {{userId}}", "values": { "userId": master } },
        })
    );
    assert_eq!(
        raised[0]["metadata"],
        json!({
            "service": "worker",
            "level": "DEBUG",
            "raisedAt": raised_at,
            "until": until,
            "raisedByUserId": master,
        })
    );
    assert_eq!(raised[0]["completedAt"], Value::Null);

    // --- The raise ended early, by whom; ending it again ends and records nothing. ---
    // The telemetry writer holds it too, and no longer finds it at its next read.
    writer.refresh(Some(&cache)).await;
    assert!(writer.known("worker").is_some());
    for ends_it in [true, false] {
        let (st, _, body) = send(
            &router,
            Method::POST,
            "/api/admin/log-level/end",
            &as_master,
            Some(json!({ "service": "worker" })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(body["ended"].is_null(), !ends_it, "{body}");
    }
    let ended = instance_logs_of(&router, &as_master, "LogLevelRaiseEnded").await?;
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0]["status"], "Succeeded");
    assert_eq!(
        ended[0]["message"],
        format!("Master admin {master} ended the raise of the log level of the worker to DEBUG before {until}: back to LOG_LEVEL.")
    );
    assert_eq!(
        ended[0]["messageTemplate"],
        "{{who}} ended the raise of the log level of {{service}} to {{level}} before {{until}}: back to LOG_LEVEL."
    );
    assert_eq!(ended[0]["metadata"]["endedByUserId"], master.as_str());
    assert_eq!(ended[0]["metadata"]["raisedByUserId"], master.as_str());
    assert!(ended[0]["completedAt"].is_string(), "{:?}", ended[0]);
    writer.refresh(Some(&cache)).await;
    assert_eq!(writer.known("worker"), None);

    // --- Raises that run out, kept as the server keeps them, seconds from their end:
    // the telemetry writer's runs out, the global Runner's is ended early. ---
    let ends_at = Utc::now() + ChronoDuration::seconds(5);
    let mut short_raises = Vec::new();
    for service in ["telemetry-writer", "runner"] {
        let raise = RaisedLogLevel::new(
            service,
            "INFO",
            ends_at - ChronoDuration::minutes(1),
            1,
            Some(master.clone()),
        );
        cache
            .set(
                &format!("{prefix}{service}"),
                serde_json::to_string(&raise)?,
                Duration::from_secs(5),
            )
            .await?;
        short_raises.push(raise);
    }
    // Both processes read them.
    for process in [&app, &writer] {
        process.refresh(Some(&cache)).await;
        assert!(process.known("telemetry-writer").is_some());
        assert!(process.known("runner").is_some());
    }
    let (st, _, body) = send(
        &router,
        Method::POST,
        "/api/admin/log-level/end",
        &as_master,
        Some(json!({ "service": "runner" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["ended"]["until"], short_raises[1].until.as_str());

    // Their time is up: both processes see them go, at once, and again.
    let left = (ends_at - Utc::now()).to_std().unwrap_or_default();
    tokio::time::sleep(left + Duration::from_millis(250)).await;
    for _ in 0..2 {
        tokio::join!(app.refresh(Some(&cache)), writer.refresh(Some(&cache)));
    }

    let ran_out = instance_logs_of(&router, &as_master, "LogLevelRaiseRanOut").await?;
    assert_eq!(ran_out.len(), 1, "{ran_out:?}");
    let writers = &short_raises[0];
    assert_eq!(ran_out[0]["status"], "Succeeded");
    assert_eq!(
        ran_out[0]["message"],
        format!(
            "The raise of the log level of the telemetry writer to INFO ran out at {}: back to LOG_LEVEL.",
            writers.until
        )
    );
    assert_eq!(
        ran_out[0]["messageTemplate"],
        "The raise of the log level of {{service}} to {{level}} ran out at {{until}}: back to LOG_LEVEL."
    );
    assert_eq!(
        ran_out[0]["messageValues"],
        json!({
            "service": { "translatableTerm": "the telemetry writer", "inSentence": true },
            "level": "INFO",
            "until": writers.until,
        })
    );
    assert_eq!(ran_out[0]["metadata"]["service"], "telemetry-writer");
    // Over when the raise was over.
    let completed_at = ran_out[0]["completedAt"]
        .as_str()
        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok());
    assert_eq!(
        completed_at,
        Some(chrono::DateTime::parse_from_rfc3339(&writers.until)?)
    );
    // The Runner's raise was ended early: recorded as such, and not as run out.
    let ended = instance_logs_of(&router, &as_master, "LogLevelRaiseEnded").await?;
    assert_eq!(ended.len(), 2, "{ended:?}");
    assert_eq!(
        ended[0]["message"],
        format!(
            "Master admin {master} ended the raise of the log level of the global runner to INFO before {}: back to LOG_LEVEL.",
            short_raises[1].until
        )
    );

    for service in ou_admin::admin_log_level::RAISED_LOG_LEVEL_SERVICES {
        let _ = valkey.delete(&format!("{prefix}{service}")).await;
    }
    for (service, until) in [
        ("worker", until.as_str()),
        ("telemetry-writer", short_raises[0].until.as_str()),
        ("runner", short_raises[1].until.as_str()),
    ] {
        let _ = valkey
            .delete(&format!("{prefix}ran-out-{service}-{until}"))
            .await;
    }
    Ok(())
}

/// A cache that keeps the raises but takes no claim on how one went back: Valkey failing
/// between the two.
struct ClaimlessCache(ou_cache::LocalCacheBackend);

#[async_trait::async_trait]
impl CacheBackend for ClaimlessCache {
    async fn get(&self, key: &str) -> Result<Option<String>, ou_cache::CacheError> {
        self.0.get(key).await
    }

    async fn set(
        &self,
        key: &str,
        value: String,
        ttl: Duration,
    ) -> Result<(), ou_cache::CacheError> {
        if key.contains("ran-out-") {
            return Err(ou_cache::CacheError::Backend(
                "Cache is not connected".to_string(),
            ));
        }
        self.0.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), ou_cache::CacheError> {
        self.0.delete(key).await
    }
}

/// A raise ended early is recorded when Valkey takes no claim (Node's `recordEnded`),
/// and one that ran out is recorded by no process that could not claim it.
#[tokio::test]
async fn a_raise_ended_early_is_recorded_when_valkey_takes_no_claim() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let cache: Arc<dyn CacheBackend> =
        Arc::new(ClaimlessCache(ou_cache::LocalCacheBackend::new(100)));
    let auth = Arc::new(InMemoryAuthResolver::new("raise-claimless-jwt-secret"));
    let (master_id, bearer) = signed_in_master_admin(&pool, &auth).await?;
    let as_master = [("authorization", bearer.as_str())];
    let (app, _app_logs) = raises_process(vec!["app"], "log-level-", &pool);
    let router = build_admin_router(
        base_admin_state(pool.clone())
            .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
            .with_cache(Arc::clone(&cache))
            .with_log_level_controller(Arc::clone(&app)),
    );

    let (st, _, body) = send(
        &router,
        Method::POST,
        "/api/admin/log-level",
        &as_master,
        Some(json!({ "service": "probe", "level": "WARN", "minutes": 30 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let (st, _, body) = send(
        &router,
        Method::POST,
        "/api/admin/log-level/end",
        &as_master,
        Some(json!({ "service": "probe" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    let ended = instance_logs_of(&router, &as_master, "LogLevelRaiseEnded").await?;
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(
        ended[0]["message"],
        format!(
            "Master admin {master_id} ended the raise of the log level of the global probes to WARN before {}: back to LOG_LEVEL.",
            body["ended"]["until"].as_str().ok_or("no until")?
        )
    );

    // A raise this process saw run out, which it cannot claim: not recorded.
    let ends_at = Utc::now() + ChronoDuration::seconds(2);
    let raise = RaisedLogLevel::new(
        "app",
        "DEBUG",
        ends_at - ChronoDuration::minutes(1),
        1,
        None,
    );
    cache
        .set(
            "log-level-app",
            serde_json::to_string(&raise)?,
            Duration::from_secs(2),
        )
        .await?;
    app.refresh(Some(&cache)).await;
    assert!(app.known("app").is_some());
    let left = (ends_at - Utc::now()).to_std().unwrap_or_default();
    tokio::time::sleep(left + Duration::from_millis(250)).await;
    app.refresh(Some(&cache)).await;
    assert!(instance_logs_of(&router, &as_master, "LogLevelRaiseRanOut")
        .await?
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn cluster_key_doctor_support_bundle_backup_host_checks_and_address_check() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };

    // GlobalConfig singleton row is already seeded by baseline migrations.

    let master_id = Uuid::new_v4();
    let regular_id = Uuid::new_v4();
    let master_api_key = Uuid::new_v4();

    let auth = Arc::new(InMemoryAuthResolver::new("doctor-jwt-secret"));
    auth.set_master_api_key(master_api_key, Some(master_id.to_string()));
    let exp = Some((Utc::now() + ChronoDuration::hours(1)).timestamp());
    let regular_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: regular_id.to_string(),
        session_id: Some("sess-regular".to_string()),
        is_master_admin: false,
        exp,
    })?;
    let regular_bearer = format!("Bearer {regular_jwt}");

    let mut env = EnvSource::new();
    env.set("ONEUPTIME_SECRET", "super-secret-must-not-leak");
    env.set("HOST", "admin.example.test");
    let state = base_admin_state(pool.clone())
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
        .with_config_snapshot(AdminConfigSnapshot::from_env(&env))
        .with_address_check_options(AddressCheckOptions::new(
            true,
            "admin.example.test",
            Arc::new(|_| "a proof of this installation".to_string()),
        ))
        .with_pg_installation_health(HealthThresholds::default());
    let router = build_admin_router(state);

    // 1. POST /api/admin/health/doctor requires clusterkey; missing/wrong keys are rejected.
    let (st_missing, _, _) =
        send(&router, Method::POST, "/api/admin/health/doctor", &[], None).await?;
    assert!(
        st_missing == StatusCode::BAD_REQUEST || st_missing == StatusCode::UNAUTHORIZED,
        "missing clusterkey should be 400/401, got {st_missing}"
    );
    let (st_wrong, _, _) = send(
        &router,
        Method::POST,
        "/api/admin/health/doctor",
        &[("clusterkey", "wrong-key")],
        None,
    )
    .await?;
    assert!(
        st_wrong == StatusCode::BAD_REQUEST || st_wrong == StatusCode::UNAUTHORIZED,
        "wrong clusterkey should be 400/401, got {st_wrong}"
    );

    // Valid clusterkey -> 200 with addressProof, checked, unchecked, and doctor-compatible findings.
    let (st_ok, _, doc_body) = send(
        &router,
        Method::POST,
        "/api/admin/health/doctor",
        &[("clusterkey", "test-cluster-key")],
        None,
    )
    .await?;
    assert_eq!(st_ok, StatusCode::OK, "POST doctor failed: {doc_body}");
    assert_eq!(doc_body["addressProof"], "a proof of this installation");
    assert!(doc_body["checked"].is_array());
    assert!(doc_body["unchecked"].is_array());
    assert_eq!(doc_body["postgres"]["reachable"], true);

    // GET /api/admin/health/doctor does NOT accept clusterkey alone; accepts master session or master API key.
    let (st_get_ck, _, _) = send(
        &router,
        Method::GET,
        "/api/admin/health/doctor",
        &[("clusterkey", "test-cluster-key")],
        None,
    )
    .await?;
    assert_eq!(st_get_ck, StatusCode::UNAUTHORIZED);

    let (st_get_key, _, get_doc) = send(
        &router,
        Method::GET,
        "/api/admin/health/doctor",
        &[("apikey", &master_api_key.to_string())],
        None,
    )
    .await?;
    assert_eq!(st_get_key, StatusCode::OK);
    assert_eq!(get_doc["addressProof"], Value::Null);

    // 2. POST & GET /api/admin/health/support-bundle (redacts secrets!)
    let (st_sb_post, raw_sb, sb_body) = send(
        &router,
        Method::POST,
        "/api/admin/health/support-bundle",
        &[("clusterkey", "test-cluster-key")],
        None,
    )
    .await?;
    assert_eq!(st_sb_post, StatusCode::OK);
    assert!(!raw_sb.contains("super-secret-must-not-leak"));
    // The doctor's checks, which `npm run doctor -- --bundle` and
    // `diagnose.sh --bundle` write as doctor.json.
    assert!(sb_body["doctor"]["findings"].is_array());
    assert!(sb_body["migrations"].is_object());
    assert!(sb_body["runningProcesses"].is_object());

    let (st_sb_get_reg, _, _) = send(
        &router,
        Method::GET,
        "/api/admin/health/support-bundle",
        &[("authorization", regular_bearer.as_str())],
        None,
    )
    .await?;
    assert_eq!(st_sb_get_reg, StatusCode::UNPROCESSABLE_ENTITY);

    let (st_sb_get_ok, _, _) = send(
        &router,
        Method::GET,
        "/api/admin/health/support-bundle",
        &[("apikey", &master_api_key.to_string())],
        None,
    )
    .await?;
    assert_eq!(st_sb_get_ok, StatusCode::OK);

    // 3. POST /api/admin/health/backup-run
    let (st_bad_bk, _, _) = send(
        &router,
        Method::POST,
        "/api/admin/health/backup-run",
        &[("clusterkey", "test-cluster-key")],
        Some(json!({ "succeeded": "yes" })),
    )
    .await?;
    assert_eq!(st_bad_bk, StatusCode::BAD_REQUEST);

    let (st_bk, _, bk_body) = send(
        &router,
        Method::POST,
        "/api/admin/health/backup-run",
        &[("clusterkey", "test-cluster-key")],
        Some(json!({
            "succeeded": true,
            "sizeInBytes": 1048576,
            "source": "docker-compose"
        })),
    )
    .await?;
    assert_eq!(st_bk, StatusCode::OK, "backup-run failed: {bk_body}");
    assert_eq!(bk_body["recorded"], true);
    assert_eq!(bk_body["succeeded"], true);

    let pg_backup: Option<Value> = sqlx::query_scalar(
        r#"SELECT "backupScriptLastRun" FROM "GlobalConfig" WHERE "deletedAt" IS NULL LIMIT 1"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        pg_backup.as_ref().and_then(|v| v["sizeInBytes"].as_u64()),
        Some(1048576)
    );

    // Kubernetes backups that last reported to a release that ran on Node.js need another
    // command, and the migrate Job's log says which, until they report with it (#18753).
    let told = json!({ "at": "2026-12-01T03:00:00.000Z", "succeeded": true, "sizeInBytes": null, "source": "kubernetes" });
    sqlx::query(r#"UPDATE "GlobalConfig" SET "backupScriptLastRun" = $1"#)
        .bind(told)
        .execute(&pool)
        .await?;
    let notice = changed_command_notice(&pool).await;
    assert!(notice.is_some_and(|notice| notice.contains("oneuptime backup-check-in")));
    // `oneuptime backup-check-in succeeded` and the chart's hourly report say no size.
    let no_size = json!({ "succeeded": true, "source": "kubernetes" });
    let no_number = json!({ "succeeded": true, "sizeInBytes": "2 GB", "source": "kubernetes" });
    for report in [no_size, no_number] {
        let (status, _, body) = send(
            &router,
            Method::POST,
            "/api/admin/health/backup-run",
            &[("clusterkey", "test-cluster-key")],
            Some(report),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["succeeded"], true);
    }
    let kept: Value = sqlx::query_scalar(r#"SELECT "backupScriptLastRun" FROM "GlobalConfig""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(kept["source"], "kubernetes");
    assert_eq!(kept["sizeInBytes"], Value::Null);
    assert_eq!(kept["release"], ou_config::BUILD_VERSION);
    assert_eq!(changed_command_notice(&pool).await, None);

    // 4. POST /api/admin/health/host-checks
    let (st_hc_bad, _, _) = send(
        &router,
        Method::POST,
        "/api/admin/health/host-checks",
        &[("clusterkey", "test-cluster-key")],
        Some(json!({ "everyMinutes": 15, "report": { "schemaVersion": 99 } })),
    )
    .await?;
    assert_eq!(st_hc_bad, StatusCode::BAD_REQUEST);

    let (st_hc_ok, _, hc_body) = send(
        &router,
        Method::POST,
        "/api/admin/health/host-checks",
        &[("clusterkey", "test-cluster-key")],
        Some(json!({
            "everyMinutes": 15,
            "report": {
                "schemaVersion": 1,
                "tool": "npm-run-doctor",
                "findings": [
                    { "id": "disk-low", "level": "warn", "component": "disk", "title": "Disk low", "details": ["secret log line"] },
                    { "id": "ok-check", "level": "ok", "component": "docker", "title": "Docker ok" }
                ],
                "skipped": [
                    { "id": "certificate-unchecked", "source": "host", "component": "certificate", "title": "openssl is not installed, so the certificate was not checked", "fix": "Install openssl." },
                    { "id": "containers-unchecked", "source": "host", "component": null },
                    { "id": "migrations", "source": "server", "component": "Database migrations", "title": "Could not be checked.", "fix": null },
                    { "source": "host", "title": "No id" }
                ]
            }
        })),
    )
    .await?;
    assert_eq!(st_hc_ok, StatusCode::OK, "host-checks failed: {hc_body}");
    assert_eq!(hc_body["received"], true);
    assert_eq!(hc_body["findings"], 1);

    // OneUptime Health says what the doctor found, in its words, under "Seen from the host",
    // and the card's line of its report.
    let (st_seen, _, seen) = send(
        &router,
        Method::GET,
        "/api/admin/health",
        &[("apikey", &master_api_key.to_string())],
        None,
    )
    .await?;
    assert_eq!(st_seen, StatusCode::OK);
    assert!(seen["checked"]
        .as_array()
        .is_some_and(|checked| checked.iter().any(|check| check == "host-checks")));
    let disk_low = seen["findings"]
        .as_array()
        .and_then(|findings| {
            findings
                .iter()
                .find(|finding| finding["id"] == "host-check-disk-low")
        })
        .ok_or_else(|| format!("no host-check-disk-low in {seen}"))?;
    assert_eq!(disk_low["level"], "warn");
    assert_eq!(disk_low["title"], "Seen from the host");
    assert_eq!(
        disk_low["sentence"],
        "On the server, npm run doctor found: disk: Disk low."
    );
    assert_eq!(seen["hostChecks"][0]["source"], "host");
    assert_eq!(seen["hostChecks"][0]["everyMinutes"], 15);
    assert_eq!(seen["hostChecks"][0]["isOverdue"], false);
    // The checks the doctor could not make, with why and the fix (#22232): its own alone, and
    // one its report only names too. By name alone for a page of a release before 19.1.
    assert_eq!(
        seen["hostChecks"][0]["skippedChecks"],
        json!([
            {
                "name": "certificate",
                "title": "openssl is not installed, so the certificate was not checked.",
                "fix": "Install openssl."
            },
            { "name": "containers-unchecked", "title": null, "fix": null }
        ])
    );
    assert_eq!(
        seen["hostChecks"][0]["skipped"],
        json!(["certificate", "containers-unchecked"])
    );
    // The doctors that ask check the host themselves: they are not told it twice.
    let (st_asked, _, asked) = send(
        &router,
        Method::POST,
        "/api/admin/health/doctor",
        &[("clusterkey", "test-cluster-key")],
        None,
    )
    .await?;
    assert_eq!(st_asked, StatusCode::OK);
    assert!(asked["findings"].as_array().is_some_and(|findings| findings
        .iter()
        .all(|finding| finding["id"] != "host-check-disk-low")));

    let (st_hc_stop, _, hc_stop) = send(
        &router,
        Method::POST,
        "/api/admin/health/host-checks",
        &[("clusterkey", "test-cluster-key")],
        Some(json!({ "stopped": true, "tool": "npm-run-doctor" })),
    )
    .await?;
    assert_eq!(st_hc_stop, StatusCode::OK);
    assert_eq!(hc_stop["forgotten"], true);
    // Its schedule turned off, nothing of it is said.
    let (_, _, forgotten) = send(
        &router,
        Method::GET,
        "/api/admin/health",
        &[("apikey", &master_api_key.to_string())],
        None,
    )
    .await?;
    assert!(forgotten["findings"]
        .as_array()
        .is_some_and(|findings| findings
            .iter()
            .all(|finding| finding["id"] != "host-check-disk-low")));
    assert!(forgotten.get("hostChecks").is_none());

    // 5. POST /api/admin/health/address-check: a process the server did not tell how to
    // open its address says it cannot run the check, rather than answer one it did not make.
    let untold = build_admin_router(
        base_admin_state(pool.clone()).with_pg_installation_health(HealthThresholds::default()),
    );
    let (st_addr, _, addr_body) = send(
        &untold,
        Method::POST,
        "/api/admin/health/address-check",
        &[("clusterkey", "test-cluster-key")],
        None,
    )
    .await?;
    assert_eq!(st_addr, StatusCode::INTERNAL_SERVER_ERROR, "{addr_body}");
    assert_eq!(
        addr_body["error"],
        "The address check cannot run in this process."
    );
    // Nor does it give the doctors a proof that OneUptime would not answer.
    let (st_doctor, _, doctor) = send(
        &untold,
        Method::POST,
        "/api/admin/health/doctor",
        &[("clusterkey", "test-cluster-key")],
        None,
    )
    .await?;
    assert_eq!(st_doctor, StatusCode::OK, "{doctor}");
    assert!(doctor["addressProof"].is_null());

    Ok(())
}

#[tokio::test]
async fn all_core_admin_health_routes_serve_live_pg_data_and_enforce_auth() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };

    // Ensure clickhouseDataPruningEnabled starts false on the seeded GlobalConfig singleton.
    sqlx::query(
        r#"
        UPDATE "GlobalConfig" SET "clickhouseDataPruningEnabled" = false WHERE "deletedAt" IS NULL
        "#,
    )
    .execute(&pool)
    .await?;

    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO "Probe" ("_id", "createdAt", "updatedAt", "version", "key", "name", "slug", "probeVersion", "reportedVersion", "lastAlive", "isGlobalProbe", "connectionStatus")
        VALUES ($1, NOW(), NOW(), 1, 'pk-1', 'Global-US', 'global-us', '18.8.0', '18.8.0', NOW(), true, 'connected')
        "#,
    )
    .bind(probe_id)
    .execute(&pool)
    .await?;

    let runner_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO "Runner" ("_id", "createdAt", "updatedAt", "version", "key", "name", "slug", "agentVersion", "lastAlive", "isGlobalRunner", "connectionStatus")
        VALUES ($1, NOW(), NOW(), 1, 'rk-1', 'Global-Runner-1', 'global-runner-1', '18.8.0', NOW(), true, 'connected'),
               (gen_random_uuid(), NOW(), NOW(), 1, 'rk-2', 'Global-Runner-2', 'global-runner-2', '18.7.6', NOW() - INTERVAL '1 hour', true, 'disconnected'),
               (gen_random_uuid(), NOW(), NOW(), 1, 'rk-3', 'Global-Runner-3', 'global-runner-3', NULL, NULL, true, NULL)
        "#,
    )
    .bind(runner_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO "InstanceHealthLog" ("_id", "createdAt", "updatedAt", "version", "eventType", "status", "message")
        VALUES ($1, NOW(), NOW(), 1, 'ClickhousePruning', 'Success', 'Pruned old partitions')
        "#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO "InstanceHealthFindingPeriod" ("_id", "createdAt", "updatedAt", "version", "findingKey", "findingId", "level", "lastLevel", "openedAt", "lastSeenAt", "checkCount", "worstFinding", "lastFinding")
        VALUES ($1, NOW(), NOW(), 1, 'clickhouse-disk', 'clickhouse-disk', 'warn', 'warn', NOW() - INTERVAL '10 minutes', NOW(), 3, $2, $2)
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(serde_json::json!({
        "id": "clickhouse-disk",
        "level": "warn",
        "title": "ClickHouse disk",
        "words": "ClickHouse's disk is 85% full.",
        "sentence": "ClickHouse's disk is 85% full.",
    }))
    .execute(&pool)
    .await?;
    // A row the record cannot read - no finding with an id - is left out.
    sqlx::query(
        r#"
        INSERT INTO "InstanceHealthFindingPeriod" ("_id", "createdAt", "updatedAt", "version", "findingKey", "findingId", "level", "lastLevel", "openedAt", "lastSeenAt", "worstFinding", "lastFinding")
        VALUES ($1, NOW(), NOW(), 1, 'disk-warn', 'disk-warn', 'warn', 'warn', NOW(), NOW(), '{}'::jsonb, '{}'::jsonb)
        "#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"
        INSERT INTO "InstanceHealthCheckRun" ("_id", "createdAt", "updatedAt", "version", "checkedAt", "fixCount", "warnCount", "isComplete")
        VALUES ($1, NOW(), NOW(), 1, NOW(), 0, 1, FALSE)
        "#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    let queue = PgJobQueue::new(pool.clone());
    queue.ensure_schema().await?;
    sqlx::query(
        r#"
        INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error", "failed_at")
        VALUES (101, 'Worker', '{"jobName":"SendAlert"}'::jsonb, 5, 'SMTP timeout', NOW()),
               (102, 'Workflow', '{"jobName":"PostWebhook"}'::jsonb, 5, 'Connection reset', NOW())
        "#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"
        INSERT INTO "ou_cron_leases" ("job_name", "owner_id", "lease_expires_at", "updated_at")
        VALUES ('health-check-cron', 'worker-1', NOW() + INTERVAL '5 minutes', NOW())
        "#,
    )
    .execute(&pool)
    .await?;

    let master_id = seed_master_admin(&pool).await?;
    let regular_id = Uuid::new_v4();
    let master_api_key = Uuid::new_v4();
    let auth = Arc::new(InMemoryAuthResolver::new("all-routes-jwt-secret"));
    auth.set_master_api_key(master_api_key, Some(master_id.to_string()));
    let exp = Some((Utc::now() + ChronoDuration::hours(1)).timestamp());
    let master_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        session_id: Some("sess-master".to_string()),
        is_master_admin: true,
        exp,
    })?;
    let regular_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: regular_id.to_string(),
        session_id: Some("sess-regular".to_string()),
        is_master_admin: false,
        exp,
    })?;
    let master_bearer = format!("Bearer {master_jwt}");
    let regular_bearer = format!("Bearer {regular_jwt}");

    let state = base_admin_state(pool.clone())
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
        .with_session_confirmation(Arc::new(Confirmations::confirming()))
        .with_pg_installation_health(HealthThresholds::default());
    let router = build_admin_router(state.clone());

    let session_get_routes = [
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
        "/api/admin/health/receiving",
        "/api/admin/health/network",
        "/api/admin/health/clickhouse-mutations",
        "/api/admin/health/postgres-lock-waits",
        "/api/admin/health/scheduled-jobs",
        "/api/admin/health/visitor-addresses",
    ];

    let api_key_or_session_get_routes = [
        "/api/admin/health/clickhouse-capacity",
        "/api/admin/health/instance-health-logs",
        "/api/admin/health/logs",
        "/api/admin/health/migrations",
        "/api/admin/health/findings-history",
    ];

    // Unauthenticated -> 401 and non-master user -> 403 across EVERY route.
    for path in session_get_routes
        .iter()
        .chain(api_key_or_session_get_routes.iter())
    {
        let (st_unauth, _, _) = send(&router, Method::GET, path, &[], None).await?;
        assert_eq!(st_unauth, StatusCode::UNAUTHORIZED, "{path} unauth");
        let (st_forbid, _, _) = send(
            &router,
            Method::GET,
            path,
            &[("authorization", regular_bearer.as_str())],
            None,
        )
        .await?;
        assert_eq!(
            st_forbid,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{path} non-admin"
        );
    }

    // Master API key works on the API-key-allowed routes, and returns 401 on session-only routes.
    for path in api_key_or_session_get_routes {
        let (st, _, _) = send(
            &router,
            Method::GET,
            path,
            &[("apikey", &master_api_key.to_string())],
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "master API key on {path}");
    }
    let (st_cap_key, _, _) = send(
        &router,
        Method::GET,
        "/api/admin/health/capacity",
        &[("apikey", &master_api_key.to_string())],
        None,
    )
    .await?;
    assert_eq!(st_cap_key, StatusCode::UNAUTHORIZED);

    // Master session succeeds on ALL routes and returns live DB values.
    let auth_hdr = [("authorization", master_bearer.as_str())];

    let (st, _, fleet) = send(
        &router,
        Method::GET,
        "/api/admin/health/fleet",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(fleet["globalProbes"][0]["name"], "Global-US");
    assert_eq!(fleet["globalRunners"][0]["name"], "Global-Runner-1");

    // The Versions page marks a global Runner that is not connected.
    let path = "/api/admin/health/versions";
    let (st, _, versions) = send(&router, Method::GET, path, &auth_hdr, None).await?;
    assert_eq!(st, StatusCode::OK);
    let runners: Vec<[&Value; 3]> = versions["globalRunners"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|runner| ["name", "version", "isConnected"].map(|key| &runner[key]))
        .collect();
    assert_eq!(
        json!(runners),
        json!([
            ["Global-Runner-1", "18.8.0", true],
            ["Global-Runner-2", "18.7.6", false],
            ["Global-Runner-3", null, false],
        ])
    );

    let (st, _, replicas) = send(
        &router,
        Method::GET,
        "/api/admin/health/probe-replicas",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    // Without Valkey attached, probe-replicas reports unchecked (`UNCHECKED_PROBE_REPLICAS`).
    assert_eq!(replicas["checked"], false);
    assert_eq!(replicas["probes"], json!([]));

    let (st, _, logs) = send(
        &router,
        Method::GET,
        "/api/admin/health/instance-health-logs",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(logs["logs"][0]["eventType"], "ClickhousePruning");

    let (st, _, hist) = send(
        &router,
        Method::GET,
        "/api/admin/health/findings-history?days=7",
        &auth_hdr,
        None,
    )
    .await?;
    // Node's answer (`InstallationHealthHistoryAnswer`).
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hist["timezone"], "UTC");
    assert_eq!(hist["isRecording"], true);
    assert!(hist["firstCheckAt"].is_string());
    assert!(hist["lastCheckAt"].is_string());
    assert_eq!(hist["periods"].as_array().map(Vec::len), Some(1));
    assert_eq!(hist["periods"][0]["findingKey"], "clickhouse-disk");
    assert_eq!(hist["periods"][0]["kind"], "clickhouse-disk");
    assert_eq!(hist["periods"][0]["level"], "warn");
    assert_eq!(hist["periods"][0]["checkCount"], 3);
    assert_eq!(hist["periods"][0]["closedAt"], Value::Null);
    assert_eq!(hist["periods"][0]["finding"]["title"], "ClickHouse disk");
    let days = hist["days"].as_array().ok_or("days")?;
    assert_eq!(days.len(), 7);
    assert_eq!(days[6]["checkCount"], 1);
    assert_eq!(days[6]["scorePercent"], 100);
    assert_eq!(days[0]["scorePercent"], Value::Null);
    assert!(hist["gaps"].is_array());
    assert!(hist["changes"].is_array());
    assert!(hist.get("openCount").is_none());

    // Days counted in the reader's zone, named as asked.
    let (st, _, zoned) = send(
        &router,
        Method::GET,
        "/api/admin/health/findings-history?days=2&timezone=europe/berlin",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(zoned["timezone"], "europe/berlin");
    assert_eq!(zoned["days"].as_array().map(Vec::len), Some(2));

    let (st, _, jf) = send(
        &router,
        Method::GET,
        "/api/admin/health/job-failures",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(jf["isChecked"], true);
    assert_eq!(jf["jobs"].as_array().map(Vec::len), Some(2));

    let (st, _, qf) = send(
        &router,
        Method::GET,
        "/api/admin/health/queue-failures",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(qf["checked"], true);
    assert_eq!(qf["queues"].as_array().map(Vec::len), Some(2));

    // Retry failed jobs on `Worker` queue and discard on `Workflow` queue.
    let (st, _, retry_res) = send(
        &router,
        Method::POST,
        "/api/admin/health/queues/Worker/failed-jobs/retry",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        retry_res,
        json!({ "queue": "Worker", "job": null, "action": "retry", "count": 1 })
    );

    let (st, _, discard_res) = send(
        &router,
        Method::POST,
        "/api/admin/health/queues/Workflow/failed-jobs/discard",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        discard_res,
        json!({ "queue": "Workflow", "job": null, "action": "discard", "count": 1 })
    );

    let (st, _, sched) = send(
        &router,
        Method::GET,
        "/api/admin/health/scheduled-jobs",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    // A lease is no record of a run: a server whose worker does not run here
    // says that it lists no job, as the page reads it.
    assert_eq!(sched["isChecked"], false);
    assert_eq!(sched["reason"], "no-jobs-here");
    assert_eq!(sched["jobs"], json!([]));

    // What this release does not count is said as not checked, never as none.
    let (st, _, body) = send(
        &router,
        Method::GET,
        "/api/admin/health/delivery",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["isChecked"], false, "{body}");
    // Where people sign in from is read from their sessions: none here.
    let (st, _, body) = send(
        &router,
        Method::GET,
        "/api/admin/health/visitor-addresses",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "checked": true,
            "windowDays": 30,
            "minimumPeople": 2,
            "trustedProxyHops": 1,
            "addressCount": 0,
            "addresses": [],
        })
    );

    for path in [
        "/api/admin/health/capacity",
        "/api/admin/health/capacity/plan",
        "/api/admin/health/versions",
        "/api/admin/health/running-processes",
        "/api/admin/health/delivery",
        "/api/admin/health/receiving",
        "/api/admin/health/clickhouse-mutations",
        "/api/admin/health/clickhouse-capacity",
        "/api/admin/health/postgres-lock-waits",
        "/api/admin/health/visitor-addresses",
        "/api/admin/health/migrations",
        "/api/admin/health/logs",
    ] {
        let (st, _, body) = send(&router, Method::GET, path, &auth_hdr, None).await?;
        assert_eq!(
            st,
            StatusCode::OK,
            "master session GET {path} failed: {body}"
        );
    }

    // Health > Processes, as the Node release answered it: without a Valkey
    // to read, the processes cannot be listed, and the page says why (#14998).
    let (st, _, processes) = send(
        &router,
        Method::GET,
        "/api/admin/health/processes",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{processes}");
    assert_eq!(processes, json!({ "processes": null }));

    // Running processes, in the Node release's shape: without a Valkey to
    // read, this process alone, saying why.
    let (st, _, running) = send(
        &router,
        Method::GET,
        "/api/admin/health/running-processes",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(running["source"], "this-process");
    assert_eq!(running["unavailableReason"], "Valkey is not connected.");
    assert_eq!(running["reportEverySeconds"], 60);
    assert_eq!(running["staleAfterSeconds"], 180);
    assert_eq!(running["valkey"], Value::Null);
    for process in running["processes"].as_array().ok_or("processes")? {
        assert_eq!(process["role"], "app");
        assert!(process["lastSeenAt"].is_string());
    }
    assert_eq!(running["stoppedReporting"], json!([]));
    assert!(running.get("allSameVersion").is_none());

    // GET /api/admin/health/network: no check in the last day, so no result,
    // and the page around it; POST cannot check without the server's settings.
    let (st, _, net_get) = send(
        &router,
        Method::GET,
        "/api/admin/health/network",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(net_get["result"], Value::Null);
    assert!(net_get["page"]["readAt"].is_string(), "{net_get}");
    assert_eq!(net_get["page"]["network"], Value::Null);
    let (st, _, _) = send(
        &router,
        Method::POST,
        "/api/admin/health/network",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    // POST /api/admin/health/actions/{kind}: the page's fields, Node's answer.
    let (st, _, act_refused) = send(
        &router,
        Method::POST,
        "/api/admin/health/actions/enable-clickhouse-pruning",
        &auth_hdr,
        Some(json!({ "triggerPercent": 80, "targetPercent": 90 })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{act_refused}");
    assert_eq!(
        act_refused["error"],
        "The pruning target must be lower than the pruning trigger."
    );
    let (st, _, act_ok) = send(
        &router,
        Method::POST,
        "/api/admin/health/actions/enable-clickhouse-pruning",
        &auth_hdr,
        Some(json!({ "triggerPercent": "85", "targetPercent": 70 })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{act_ok}");
    assert_eq!(act_ok["kind"], "enable-clickhouse-pruning");
    assert_eq!(act_ok["isDone"], true);
    assert_eq!(act_ok["values"], json!({ "trigger": "85", "target": "70" }));
    assert!(act_ok["words"]
        .as_str()
        .is_some_and(|w| w.contains("{{trigger}}")));
    let (pruning_enabled, trigger, target): (bool, Option<i32>, Option<i32>) = sqlx::query_as(
        r#"SELECT "clickhouseDataPruningEnabled", "clickhouseDataPruningThresholdPercent",
                  "clickhouseDataPruningTargetPercent"
           FROM "GlobalConfig" WHERE "deletedAt" IS NULL LIMIT 1"#,
    )
    .fetch_one(&pool)
    .await?;
    assert!(pruning_enabled);
    assert_eq!((trigger, target), (Some(85), Some(70)));
    // Recorded in OneUptime Health > Instance Logs.
    let logged: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "InstanceHealthLog"
           WHERE "eventType" = 'ClickHousePruningTurnedOn' AND "status" = 'Succeeded'
             AND "message" LIKE '%turned on automatic pruning of ClickHouse%85%70%'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(logged, 1);

    // Retrying needs the queue, and retries that queue's failed jobs alone.
    let (st, _, _) = send(
        &router,
        Method::POST,
        "/api/admin/health/actions/retry-failed-jobs",
        &auth_hdr,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, retried) = send(
        &router,
        Method::POST,
        "/api/admin/health/actions/retry-failed-jobs",
        &auth_hdr,
        Some(json!({ "queue": "Worker" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{retried}");
    assert_eq!(retried["failedJobs"]["queue"], "Worker");
    assert_eq!(retried["failedJobs"]["action"], "retry");
    assert_eq!(retried["values"]["queue"], "Worker");

    // Default AdminState (Community Edition) refuses Enterprise health actions with 402.
    let (st, _, ce_refused) = send(
        &router,
        Method::POST,
        "/api/admin/health/actions/terminate-postgres-backend",
        &auth_hdr,
        Some(json!({ "pid": "2147483000" })),
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED, "{ce_refused}");
    assert_eq!(ce_refused["error"], COMMUNITY_EDITION_MESSAGE);

    // Licensed Enterprise Edition runs the action: a PostgreSQL process named as text,
    // that blocks nobody, is not ended.
    #[derive(Debug)]
    struct InstanceHealthLicensed;
    impl EnterpriseFeatures for InstanceHealthLicensed {
        fn is_feature_active(&self, feature: &str) -> bool {
            feature == "instance-health"
        }
        fn is_enterprise_edition(&self) -> bool {
            true
        }
    }
    let ee_router = build_admin_router(
        state
            .clone()
            .with_enterprise_features(Arc::new(InstanceHealthLicensed)),
    );
    let (st, _, not_blocking) = send(
        &ee_router,
        Method::POST,
        "/api/admin/health/actions/terminate-postgres-backend",
        &auth_hdr,
        Some(json!({ "pid": "2147483000" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{not_blocking}");
    assert_eq!(not_blocking["isDone"], false);
    assert_eq!(not_blocking["values"]["pid"], "2147483000");
    assert!(not_blocking["words"].is_string());

    // A server whose start does not apply the migrations sends the
    // migrate Job's fix, and runs none itself.
    let (st, _, job_refused) = send(
        &router,
        Method::POST,
        "/api/admin/health/actions/rerun-pending-migrations",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{job_refused}");
    assert_eq!(
        job_refused["error"],
        ou_admin::admin_health_routes::MIGRATIONS_APPLIED_BY_A_JOB
    );

    let (st_unknown, _, _) = send(
        &router,
        Method::POST,
        "/api/admin/health/actions/not-a-real-action",
        &auth_hdr,
        None,
    )
    .await?;
    assert_eq!(st_unknown, StatusCode::BAD_REQUEST);

    Ok(())
}

#[tokio::test]
async fn queue_liveness_worker_counts_and_self_heartbeat_surface_in_admin_health_and_self_monitoring(
) -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let jobs = PgJobQueue::new(pool.clone());
    jobs.ensure_schema().await?;

    let master_id = seed_master_admin(&pool).await?;
    let cache: Arc<dyn CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(64));
    let auth = Arc::new(InMemoryAuthResolver::new("liveness-jwt-secret"));
    let master_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        session_id: Some("sess-live".to_string()),
        is_master_admin: true,
        exp: Some((Utc::now() + ChronoDuration::hours(1)).timestamp()),
    })?;
    let auth_hdr = format!("Bearer {master_jwt}");

    let router = build_admin_router(
        base_admin_state(pool.clone())
            .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
            .with_cache(Arc::clone(&cache))
            .with_self_heartbeat_url(Some("https://hb.example.com/ingest/very-secret-token"))
            .with_monitored_queues(["WorkerCritical", "WorkerNotifications", "Worker"])
            .with_pg_installation_health(HealthThresholds::default()),
    );

    // 1. No workers yet -> Fix finding `no-queue-workers`.
    let (st, _, health) = send(
        &router,
        Method::GET,
        "/api/admin/health",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(health["status"], "unhealthy");
    let findings = health["findings"]
        .as_array()
        .ok_or("expected findings array")?;
    assert!(
        findings
            .iter()
            .any(|f| f["id"] == "no-queue-workers" && f["level"] == "fix"),
        "expected no-queue-workers fix finding: {health}"
    );

    // 2. Register 2 active workers covering all 3 queues + 1 overdue scheduled job + failed heartbeat.
    jobs.heartbeat_queue_workers(
        &["WorkerCritical", "WorkerNotifications", "Worker"],
        "w-a",
        Some("18.7.0"),
        Duration::from_secs(90),
    )
    .await?;
    jobs.heartbeat_queue_workers(
        &["WorkerCritical"],
        "w-b",
        Some("18.7.0"),
        Duration::from_secs(90),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at")
           VALUES ('WorkerCritical', '{"jobName":"SelfHeartbeat:Send","isScheduledRun":true}'::jsonb, 'queued', 'repeat:SelfHeartbeat:Send:99', $1)"#,
    )
    .bind(Utc::now() - ChronoDuration::minutes(8))
    .execute(&pool)
    .await?;
    cache
        .set(
            ou_admin::health_findings::SELF_HEARTBEAT_CACHE_KEY,
            r#"{"at":"2026-12-04T12:00:00Z","statusCode":503,"error":null}"#.to_string(),
            Duration::from_secs(600),
        )
        .await?;

    let (st, _, health2) = send(
        &router,
        Method::GET,
        "/api/admin/health",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(health2["workers"]["activeWorkers"], 2);
    assert_eq!(health2["queues"]["byQueue"]["WorkerCritical"]["workers"], 2);
    assert_eq!(health2["queues"]["byQueue"]["WorkerCritical"]["overdue"], 1);
    assert_eq!(health2["selfHeartbeat"]["host"], "hb.example.com");
    let findings2 = health2["findings"]
        .as_array()
        .ok_or("expected findings2 array")?;
    assert!(
        !findings2.iter().any(|f| f["id"] == "no-queue-workers"),
        "no-queue-workers should clear once workers heartbeat: {health2}"
    );
    assert!(
        findings2
            .iter()
            .any(|f| f["id"] == "scheduled-jobs-overdue"),
        "expected scheduled-jobs-overdue finding: {health2}"
    );
    // On-call paging's oldest job has waited past its two minutes.
    assert!(
        findings2.iter().any(|f| f["id"] == "queue-backlog-WorkerCritical"
            && f["level"] == "warn"
            && f["sentence"]
                == "The oldest job in the WorkerCritical queue has waited 8 minutes (1 waiting), so the workers are behind."),
        "expected the WorkerCritical queue's finding: {health2}"
    );
    assert!(
        findings2
            .iter()
            .any(|f| f["id"] == "self-heartbeat-not-taken"),
        "expected self-heartbeat-not-taken finding: {health2}"
    );

    // 3. `/api/admin/self-monitoring` exposes host/lastSentAt/lastAnswered and NEVER leaks secret token.
    let (st, _, sm) = send(
        &router,
        Method::GET,
        "/api/admin/self-monitoring",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sm["heartbeat"]["host"], "hb.example.com");
    assert_eq!(sm["heartbeat"]["lastSentAt"], "2026-12-04T12:00:00Z");
    assert_eq!(sm["heartbeat"]["lastAnswered"], false);
    assert!(!sm.to_string().contains("very-secret-token"));

    // Whoever watches requires a secret (#16330): what to set, by its name only.
    cache
        .set(
            ou_admin::health_findings::SELF_HEARTBEAT_CACHE_KEY,
            r#"{"at":"2026-12-04T12:00:30Z","statusCode":401,"error":null}"#.to_string(),
            Duration::from_secs(600),
        )
        .await?;
    let (_, _, refused) = send(
        &router,
        Method::GET,
        "/api/admin/health",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    let refused = refused["findings"]
        .as_array()
        .and_then(|found| found.iter().find(|f| f["id"] == "self-heartbeat-not-taken"))
        .ok_or("no finding of a heartbeat refused with 401")?;
    let sentence = refused["sentence"].as_str().unwrap_or_default();
    assert!(
        sentence.starts_with("The heartbeat URL refused the heartbeat with 401 at"),
        "{sentence}"
    );
    let fix = refused["fixSentence"].as_str().unwrap_or_default();
    assert!(fix.contains("SELF_HEARTBEAT_SECRET"), "{fix}");
    // Monitor This OneUptime shows what it was answered.
    let (_, _, sm) = send(
        &router,
        Method::GET,
        "/api/admin/self-monitoring",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(sm["heartbeat"]["lastAnswered"], false);
    assert_eq!(sm["heartbeat"]["lastStatusCode"], 401);

    // 4. Record successful 200 attempt -> lastAnswered flips true and warning clears.
    cache
        .set(
            ou_admin::health_findings::SELF_HEARTBEAT_CACHE_KEY,
            r#"{"at":"2026-12-04T12:01:00Z","statusCode":200,"error":null}"#.to_string(),
            Duration::from_secs(600),
        )
        .await?;
    let (st, _, sm_ok) = send(
        &router,
        Method::GET,
        "/api/admin/self-monitoring",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sm_ok["heartbeat"]["lastAnswered"], true);

    Ok(())
}

/// OneUptime Health > Migrations answers as the Node release does (#14399):
/// a database this release migrated is up to date, not unreachable, and
/// what a newer release's upgrade left in it is read back.
#[tokio::test]
async fn the_migrations_page_reads_a_migrated_database_and_what_an_upgrade_left() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let master_id = Uuid::new_v4();
    let master_api_key = Uuid::new_v4();
    let auth = Arc::new(InMemoryAuthResolver::new("migrations-jwt-secret"));
    auth.set_master_api_key(master_api_key, Some(master_id.to_string()));
    let router = build_admin_router(
        base_admin_state(pool.clone())
            .with_app_version("18.8.0")
            .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>),
    );
    let api_key = master_api_key.to_string();
    let headers = [("apikey", api_key.as_str())];
    let (defined, data_defined) = ou_admin::migration_status::shipped_migrations();

    // A database this release migrated: everything applied, nothing failed.
    let (status, text, answer) = send(
        &router,
        Method::GET,
        "/api/admin/health/migrations",
        &headers,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{text}");
    for runner in ["postgres", "dataMigrations"] {
        assert_eq!(answer[runner]["connected"], true, "{runner}: {text}");
        assert_eq!(answer[runner]["isUpToDate"], true, "{runner}");
        assert_eq!(answer[runner]["totalPending"], 0, "{runner}");
        assert_eq!(answer[runner]["pendingMigrations"], json!([]), "{runner}");
        assert_eq!(answer[runner]["recentFailures"], json!([]), "{runner}");
        assert!(answer[runner].get("error").is_none(), "{runner}");
    }
    assert_eq!(answer["postgres"]["totalDefined"], defined.len());
    assert_eq!(answer["postgres"]["totalApplied"], defined.len());
    assert_eq!(
        answer["postgres"]["latestAppliedMigration"]["name"],
        answer["postgres"]["latestDefinedMigration"]["name"]
    );
    assert_eq!(answer["postgres"]["migrationsAhead"], json!([]));
    assert_eq!(answer["dataMigrations"]["totalDefined"], data_defined.len());
    assert_eq!(answer["dataMigrations"]["totalApplied"], data_defined.len());
    assert_eq!(answer["dataMigrations"]["migratedBy"], Value::Null);
    for block in ["upgrade", "run", "clickhouseSchema"] {
        assert_eq!(answer[block], Value::Null, "{block}");
    }
    assert_eq!(answer["startupMigrations"], json!({ "recentFailures": [] }));

    // A newer release's upgrade: a schema migration of its own applied, the
    // last of this release's undone, its data migration failed, its run
    // failed, and its ClickHouse schema sync could not change a column.
    let last = defined.last().cloned().ok_or("a schema migration")?;
    sqlx::query(r#"DELETE FROM "migrations" WHERE "name" = $1"#)
        .bind(&last)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "migrations" ("timestamp", "name")
           VALUES (9999999999990, 'AddSomethingNewer9999999999990')"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataMigrations" ("_id", "name", "executed", "executedAt", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), 'MigratedBy:9999999999990: 19.0.0', true, '2026-12-16T09:05:00Z', NOW(), NOW(), 1)"#,
    )
    .execute(&pool)
    .await?;
    for (kind, name, version) in [
        ("PostgresSchema", last.as_str(), "18.8.0"),
        ("DataMigration", "BackfillSomethingNewer", "19.0.0"),
        ("StartupMigration", "WarmTheCache", "19.0.0"),
    ] {
        sqlx::query(
            r#"INSERT INTO "MigrationFailure" ("_id", "createdAt", "updatedAt", "version", "migrationName", "migrationType",
                   "errorMessage", "errorStack", "attemptedAt", "hostName", "appVersion")
               VALUES (gen_random_uuid(), NOW(), NOW(), 1, $1, $2, 'relation "Thing" does not exist', NULL,
                   NOW() - INTERVAL '10 minutes', 'oneuptime-migrate-7c9d', $3)"#,
        )
        .bind(name)
        .bind(kind)
        .bind(version)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "MigrationRun" ("_id", "createdAt", "updatedAt", "version", "appVersion", "runner", "hostName",
               "status", "phase", "migrationName", "migrationIndex", "migrationTotal", "errorMessage",
               "startedAt", "heartbeatAt", "migrationStartedAt", "finishedAt")
           VALUES (gen_random_uuid(), NOW(), NOW(), 1, '19.0.0', 'MigrateJob', 'oneuptime-migrate-7c9d',
               'Failed', 'DataMigration', 'BackfillSomethingNewer', 3, 7, 'relation "Thing" does not exist',
               NOW() - INTERVAL '20 minutes', NOW() - INTERVAL '10 minutes', NOW() - INTERVAL '12 minutes',
               NOW() - INTERVAL '10 minutes')"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ClickhouseSchemaSync" ("_id", "createdAt", "updatedAt", "version", "appVersion", "hostName",
               "status", "errorMessage", "issues", "syncedAt")
           VALUES (gen_random_uuid(), NOW(), NOW(), 1, '19.0.0', 'oneuptime-migrate-7c9d', 'Done', NULL,
               '[{"kind":"ColumnType","table":"LogItemV2","column":"body","expectedType":"String","actualType":"LowCardinality(String)"}]'::jsonb,
               NOW() - INTERVAL '15 minutes')"#,
    )
    .execute(&pool)
    .await?;

    let (status, text, answer) = send(
        &router,
        Method::GET,
        "/api/admin/health/migrations",
        &headers,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{text}");
    let postgres = &answer["postgres"];
    assert_eq!(postgres["connected"], true);
    assert_eq!(postgres["isUpToDate"], false);
    assert_eq!(postgres["totalPending"], 1);
    assert_eq!(postgres["pendingMigrations"], json!([last]));
    assert_eq!(
        postgres["migrationsAhead"],
        json!(["AddSomethingNewer9999999999990"])
    );
    assert_eq!(
        postgres["latestAppliedMigration"],
        json!({ "name": "AddSomethingNewer9999999999990", "timestamp": 9_999_999_999_990_i64 })
    );
    assert_eq!(postgres["recentFailures"][0]["migrationName"], last);
    assert_eq!(postgres["recentFailures"][0]["isApplied"], false);
    assert_eq!(postgres["recentFailures"][0]["errorStack"], Value::Null);
    assert_eq!(
        postgres["recentFailures"][0]["hostName"],
        "oneuptime-migrate-7c9d"
    );
    assert_eq!(
        postgres["lastFailedAt"],
        postgres["recentFailures"][0]["attemptedAt"]
    );

    let data = &answer["dataMigrations"];
    assert_eq!(data["isUpToDate"], true);
    assert_eq!(
        data["recentFailures"][0]["migrationName"],
        "BackfillSomethingNewer"
    );
    assert_eq!(data["recentFailures"][0]["isApplied"], false);
    assert_eq!(
        data["migratedBy"],
        json!({ "version": "19.0.0", "at": "2026-12-16T09:05:00.000Z" })
    );

    // Its latest run failed ten minutes ago: the upgrade to 19.0.0 stopped there.
    assert_eq!(answer["run"]["appVersion"], "19.0.0");
    assert_eq!(answer["run"]["status"], "Failed");
    assert_eq!(answer["run"]["migrationIndex"], 3);
    assert!(answer["run"]["readAt"].is_string());
    assert_eq!(answer["upgrade"]["state"], "failed");
    assert_eq!(answer["upgrade"]["targetVersion"], "19.0.0");
    assert_eq!(answer["upgrade"]["migrationName"], "BackfillSomethingNewer");
    assert_eq!(
        answer["upgrade"]["reason"],
        "relation \"Thing\" does not exist"
    );
    assert_eq!(answer["clickhouseSchema"]["status"], "Done");
    assert_eq!(
        answer["clickhouseSchema"]["issues"][0]["kind"],
        "ColumnType"
    );
    assert_eq!(
        answer["startupMigrations"]["recentFailures"][0]["migrationName"],
        "WarmTheCache"
    );
    assert!(answer["startupMigrations"]["recentFailures"][0]
        .get("isApplied")
        .is_none());

    // Before the tables the failures and runs are kept in exist, none.
    sqlx::query(r#"DROP TABLE "MigrationFailure", "MigrationRun", "ClickhouseSchemaSync""#)
        .execute(&pool)
        .await?;
    let (status, text, answer) = send(
        &router,
        Method::GET,
        "/api/admin/health/migrations",
        &headers,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(answer["postgres"]["connected"], true);
    assert_eq!(answer["postgres"]["recentFailures"], json!([]));
    assert_eq!(answer["dataMigrations"]["recentFailures"], json!([]));
    assert_eq!(answer["run"], Value::Null);
    assert_eq!(answer["clickhouseSchema"], Value::Null);
    assert_eq!(answer["upgrade"], Value::Null);
    Ok(())
}

/// Running processes reads what the processes said in Valkey, as the global
/// probes' check-ins write it, the release of Valkey, and the global Runners
/// as their check-ins left them (#14399). The hash is a scratch key of this
/// test's own, removed after.
#[tokio::test]
async fn running_processes_read_the_hash_valkeys_release_and_the_global_runners() -> TestResult {
    use ou_admin::fleet_processes::{
        process_seen_now, read_global_runners, read_processes, running_processes_answer,
        FleetReading,
    };

    let now = Utc::now();
    if let Some(valkey) = connect_valkey().await? {
        let key = format!("ou-admin-test:{}:fleet-processes", Uuid::new_v4());
        let probe = json!({
            "role": "probe",
            "hostname": "probe-7c9d",
            "version": "18.8.0",
            "startedAt": (now - ChronoDuration::hours(1)).to_rfc3339(),
            "lastSeenAt": now.to_rfc3339(),
        });
        valkey
            .hash_set_with_expiry(
                &key,
                r#"["probe","probe-7c9d"]"#,
                &probe.to_string(),
                Duration::from_secs(60),
            )
            .await?;
        let (entries, release) = read_processes(Some(&*valkey), &key).await;
        let removed = valkey
            .hash_delete(&key, &[r#"["probe","probe-7c9d"]"#.to_string()])
            .await?;
        assert_eq!(removed, 1);
        let entries = entries?;
        assert_eq!(entries.len(), 1);
        let release = release.ok_or("Valkey's release")?;
        assert!(release["version"].as_str().is_some_and(|v| !v.is_empty()));
        assert!(["valkey", "redis"].contains(&release["engine"].as_str().unwrap_or_default()));

        let answer = running_processes_answer(
            FleetReading {
                entries: Ok(entries),
                own: process_seen_now("app", "app-7c9d", Some("18.8.0"), None, None, now),
                runners: Vec::new(),
                valkey: Some(release),
            },
            now,
        );
        assert_eq!(answer["source"], "fleet");
        assert_eq!(answer["processes"][0]["hostname"], "app-7c9d");
        assert_eq!(answer["processes"][1]["hostname"], "probe-7c9d");
        assert_eq!(answer["isMixedVersions"], false);
        assert!(valkey.hash_entries(&key).await?.is_empty());
    }

    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    for (name, is_global, host_info, last_alive) in [
        (
            "Global-Runner-1",
            true,
            json!({ "hostname": "runner-7c9d", "os": "linux" }),
            Some(now),
        ),
        // A project's own Runner, one that names no host, and one gone a week.
        (
            "Project-Runner",
            false,
            json!({ "hostname": "runner-project" }),
            Some(now),
        ),
        (
            "Global-Runner-2",
            true,
            json!({ "hostname": 42 }),
            Some(now),
        ),
        (
            "Global-Runner-3",
            true,
            json!({ "hostname": "runner-gone" }),
            Some(now - ChronoDuration::days(7)),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Runner" ("_id", "createdAt", "updatedAt", "version", "key", "name", "slug",
                   "agentVersion", "lastAlive", "isGlobalRunner", "connectionStatus", "hostInfo")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, '18.8.0', $5, $6, 'connected', $7)"#,
        )
        .bind(Uuid::new_v4())
        .bind(format!("key-{name}"))
        .bind(name)
        .bind(name.to_lowercase())
        .bind(last_alive)
        .bind(is_global)
        .bind(host_info)
        .execute(&pool)
        .await?;
    }
    let runners = read_global_runners(&pool).await;
    assert_eq!(runners.len(), 1, "{runners:?}");
    assert_eq!(runners[0].role, "runner");
    assert_eq!(runners[0].hostname, "runner-7c9d");
    assert_eq!(runners[0].version.as_deref(), Some("18.8.0"));
    assert_eq!(runners[0].started_at, None);
    Ok(())
}

/// Each server process records its start, its view every ten seconds and
/// its clean stop, and Health > Processes reads them back, as the Node
/// release's `ProcessRegistry` (#14998): a boot that said nothing before the
/// next one started on its host ended uncleanly, and counts as a restart; a
/// stopped one stopped. Keys of this test's own, taken out after.
#[tokio::test]
async fn each_process_records_its_boots_and_its_view_and_the_fleet_reads_them() -> TestResult {
    use ou_admin::process_health::ProcessEnd;
    use ou_admin::process_registry::{
        process_config, read_fleet, ProcessIdentity, ProcessRegistry, ProcessRegistryKeys,
    };

    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    let prefix = format!("ou-admin-test:{}", Uuid::new_v4());
    let keys = ProcessRegistryKeys {
        views: format!("{prefix}:process-registry:views"),
        boots: format!("{prefix}:process-registry:boots"),
    };
    let now = Utc::now();
    let worker_env = EnvSource::from_pairs([
        ("POD_NAME", "oneuptime-worker-1"),
        ("ENCRYPTION_SECRET", "a-secret-never-sent"),
        ("APP_ROLE", "worker"),
        ("HOST", "status.acme.org"),
        ("LOG_LEVEL", "debug"),
        ("HTTP_PROTOCOL", "http"),
        ("DISABLE_INSTANCE_CHECK_IN", "yes"),
        (
            "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
            "https://user:token-never-sent@otel.acme.org",
        ),
        ("PATH", "/usr/local/bin:/usr/bin"),
    ]);
    let registry = |env: &EnvSource, role: &str, started: chrono::DateTime<Utc>| {
        ProcessRegistry::new(
            ProcessIdentity::new(role, "18.8.0", env, started),
            process_config(env),
            Arc::clone(&valkey),
            keys.clone(),
        )
    };

    // A worker that ran, then was killed: it said nothing as it ended.
    let killed = registry(&worker_env, "worker", now - ChronoDuration::minutes(30));
    killed
        .announce_start(now - ChronoDuration::minutes(30))
        .await?;
    killed.report(now - ChronoDuration::minutes(2)).await?;
    // Its host's next boot starts with what the killed one last reported.
    let worker = registry(&worker_env, "worker", now - ChronoDuration::minutes(1));
    worker
        .announce_start(now - ChronoDuration::minutes(1))
        .await?;
    worker.report(now).await?;
    // An app process on a host of its own, stopped cleanly, once.
    let app_env = EnvSource::from_pairs([("POD_NAME", "oneuptime-app-1")]);
    let app = registry(&app_env, "all", now - ChronoDuration::minutes(20));
    app.announce_start(now - ChronoDuration::minutes(20))
        .await?;
    app.report(now).await?;
    app.record_stopped().await;
    app.record_stopped().await;
    // A stopped process writes no view again.
    app.report(now).await?;

    let fleet = read_fleet(&valkey, &keys, None, Utc::now(), "kubernetes").await?;
    assert_eq!(fleet.install_kind, "kubernetes");
    assert_eq!(
        fleet
            .running
            .iter()
            .map(|process| (
                process.view.hostname.as_str(),
                process.view.role.as_str(),
                process.unclean_restarts_last_hour
            ))
            .collect::<Vec<_>>(),
        vec![("oneuptime-worker-1", "worker", 1)]
    );
    assert_eq!(
        fleet
            .ended
            .iter()
            .map(|boot| (boot.boot_id.as_str(), boot.end, boot.is_restarted))
            .collect::<Vec<_>>(),
        vec![
            (app.identity().boot_id.as_str(), ProcessEnd::Stopped, false),
            (
                killed.identity().boot_id.as_str(),
                ProcessEnd::Unclean,
                true
            ),
        ]
    );
    assert!(fleet.missing_roles.is_empty(), "{:?}", fleet.missing_roles);
    // The view says what the process reads of its settings: a fingerprint of
    // each setting every process must share, never a value.
    let config = fleet.running[0]
        .view
        .config
        .as_ref()
        .ok_or("the worker's settings")?;
    assert_eq!(config.fingerprints.len(), 7);
    assert!(!serde_json::to_string(&fleet)?.contains("a-secret-never-sent"));
    // And the settings of OneUptime's own it runs with at another value than
    // their default, as the Node release's getProcessSettings said them
    // (#12880): not one at its default (HTTP_PROTOCOL) or at a value it
    // cannot read (DISABLE_INSTANCE_CHECK_IN), never a secret or the
    // system's own, and an address without its credentials.
    let settings = json!({
        "APP_ROLE": "worker",
        "HOST": "status.acme.org",
        "LOG_LEVEL": "DEBUG",
        "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT": "https://***@otel.acme.org",
    });
    assert_eq!(
        serde_json::to_value(config.settings.as_ref().ok_or("its settings")?)?,
        settings
    );
    let views = valkey.hash_entries(&keys.views).await?;
    let written: Value = serde_json::from_str(
        views
            .get("oneuptime-worker-1|worker")
            .ok_or("the worker's view")?,
    )?;
    assert_eq!(written["config"]["settings"], settings);
    assert!(!views
        .values()
        .any(|view| view.contains("token-never-sent") || view.contains("a-secret-never-sent")));
    // A setting found invalid after the start is in the next report: the
    // Node release read what it says of its settings at every one.
    ou_config::record_invalid_setting("OU_TEST_FOUND_INVALID_LATER");
    worker.report(Utc::now()).await?;
    let views = valkey.hash_entries(&keys.views).await?;
    let later: Value = serde_json::from_str(
        views
            .get("oneuptime-worker-1|worker")
            .ok_or("the worker's view")?,
    )?;
    assert!(
        later["config"]["invalidEnvVars"]
            .as_array()
            .is_some_and(|names| names.contains(&json!("OU_TEST_FOUND_INVALID_LATER"))),
        "{later}"
    );
    assert_eq!(later["config"]["settings"], settings);
    assert_eq!(fleet.running[0].view.heap_used_bytes, None);
    assert_eq!(fleet.running[0].view.samples.len(), 1);

    // The boots, newest first: the app's stop, then the starts.
    let boots = valkey.list_range(&keys.boots, 0, -1).await?;
    assert_eq!(boots.len(), 4, "{boots:?}");
    let newest: Value = serde_json::from_str(&boots[0])?;
    assert_eq!(newest["event"], "stopped");
    assert_eq!(newest["hostname"], "oneuptime-app-1");
    let restart: Value = serde_json::from_str(&boots[2])?;
    assert_eq!(restart["event"], "started");
    assert_eq!(
        restart["previous"]["bootId"],
        json!(killed.identity().boot_id)
    );

    // The reader's own view is taken live, in place of what it last wrote;
    // a view no process rewrote for an hour is forgotten.
    let gone_view = json!({
        "bootId": "gone", "hostname": "oneuptime-worker-9", "role": "worker",
        "version": "18.8.0",
        "startedAt": (now - ChronoDuration::hours(3)).to_rfc3339(),
        "reportedAt": (now - ChronoDuration::hours(2)).to_rfc3339(),
    });
    valkey
        .hash_set_with_expiry(
            &keys.views,
            "oneuptime-worker-9|worker",
            &gone_view.to_string(),
            Duration::from_secs(60),
        )
        .await?;
    let live = read_fleet(
        &valkey,
        &keys,
        Some(worker.own_view(Utc::now())),
        Utc::now(),
        "kubernetes",
    )
    .await?;
    assert_eq!(live.running.len(), 1);
    assert!(!valkey
        .hash_entries(&keys.views)
        .await?
        .contains_key("oneuptime-worker-9|worker"));

    valkey.delete(&keys.views).await?;
    valkey.delete(&keys.boots).await?;
    Ok(())
}

#[tokio::test]
async fn a_process_says_in_valkey_that_it_runs_until_it_stops() -> TestResult {
    use ou_admin::fleet_processes::{
        fleet_process_field, forget_fleet_process, forget_invalid_fleet_processes,
        prune_fleet_processes, record_fleet_process, report_fleet_process, FleetProcessReport,
    };

    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    // A key of this test's own, taken out at the end.
    let key = format!("ou-admin-test:{}:fleet-processes", Uuid::new_v4());
    let now = Utc::now();
    let started_at = now - ChronoDuration::hours(1);
    let worker = FleetProcessReport {
        role: "worker".to_string(),
        hostname: " oneuptime-worker-7c9d ".to_string(),
        version: Some("19.0.0".to_string()),
        git_sha: Some("unknown".to_string()),
        started_at: Some(started_at),
    };
    let worker_field = fleet_process_field("worker", "oneuptime-worker-7c9d");
    record_fleet_process(&valkey, &key, &worker, now).await?;
    let entries = valkey.hash_entries(&key).await?;
    let written: Value = serde_json::from_str(entries.get(&worker_field).ok_or("the worker")?)?;
    let iso = |at: chrono::DateTime<Utc>| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    assert_eq!(
        written,
        json!({
            "role": "worker",
            "hostname": "oneuptime-worker-7c9d",
            "version": "19.0.0",
            "gitSha": null,
            "startedAt": iso(started_at),
            "lastSeenAt": iso(now),
        })
    );
    // What a day unseen, or no process, leaves is taken out by a prune.
    let gone = FleetProcessReport {
        hostname: "oneuptime-worker-old".to_string(),
        ..worker.clone()
    };
    record_fleet_process(&valkey, &key, &gone, now - ChronoDuration::days(2)).await?;
    valkey
        .hash_set_with_expiry(&key, "not-a-process", "{", Duration::from_secs(60))
        .await?;
    assert_eq!(valkey.hash_entries(&key).await?.len(), 3);
    assert_eq!(prune_fleet_processes(&valkey, &key, now).await?, 2);
    assert_eq!(
        valkey
            .hash_entries(&key)
            .await?
            .into_keys()
            .collect::<Vec<_>>(),
        vec![worker_field.clone()]
    );

    // A read takes them out too, but the reader's own field, which it says itself.
    valkey
        .hash_set_with_expiry(&key, "not-a-process", "{", Duration::from_secs(60))
        .await?;
    let own_field = fleet_process_field("app", "oneuptime-app-7c9d");
    valkey
        .hash_set_with_expiry(&key, &own_field, "{", Duration::from_secs(60))
        .await?;
    let entries = valkey.hash_entries(&key).await?;
    assert_eq!(
        forget_invalid_fleet_processes(&valkey, &key, &entries, Some(own_field.as_str()), now)
            .await?,
        1
    );
    let mut left: Vec<String> = valkey.hash_entries(&key).await?.into_keys().collect();
    left.sort();
    let mut expected = vec![worker_field.clone(), own_field.clone()];
    expected.sort();
    assert_eq!(left, expected);

    // A process that stops takes itself out.
    forget_fleet_process(&valkey, &key, &worker).await?;
    assert!(!valkey.hash_entries(&key).await?.contains_key(&worker_field));

    // The reporter says at once that it runs, and takes itself out as it stops.
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let reporter = tokio::spawn(report_fleet_process(
        Arc::clone(&valkey),
        key.clone(),
        worker.clone(),
        async move {
            let _ = stopped.await;
        },
    ));
    let mut said = false;
    for _ in 0..50 {
        if valkey.hash_entries(&key).await?.contains_key(&worker_field) {
            said = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(said, "the reporter said that the worker runs");
    let _ = stop.send(());
    tokio::time::timeout(Duration::from_secs(10), reporter).await??;
    assert!(!valkey.hash_entries(&key).await?.contains_key(&worker_field));

    let fields: Vec<String> = valkey.hash_entries(&key).await?.into_keys().collect();
    valkey.hash_delete(&key, &fields).await?;
    assert!(valkey.hash_entries(&key).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_process_that_starts_writes_its_start_and_a_new_version_to_the_change_log() -> TestResult
{
    use ou_admin::instance_changes::{
        process_started_changes, read_last_version, record_process_started,
        write_instance_change_event, PROCESS_STARTED, VERSION_CHANGED,
    };

    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let now = Utc::now();
    // The first process: nothing to compare its version with.
    assert_eq!(
        record_process_started(&pool, "all", "oneuptime-7c9d", "18.8.0", now).await,
        vec![PROCESS_STARTED]
    );
    // Another of the same version.
    assert_eq!(
        record_process_started(
            &pool,
            "worker",
            "oneuptime-worker-7c9d",
            "18.8.0",
            now + ChronoDuration::seconds(1)
        )
        .await,
        vec![PROCESS_STARTED]
    );
    // One that runs no known version says nothing of a change.
    assert_eq!(
        record_process_started(
            &pool,
            "all",
            "oneuptime-dev",
            "unknown",
            now + ChronoDuration::seconds(2)
        )
        .await,
        vec![PROCESS_STARTED]
    );
    let last = read_last_version(&pool).await?.ok_or("a last version")?;
    assert_eq!(last.app_version, "18.8.0");

    // The upgrade.
    assert_eq!(
        record_process_started(
            &pool,
            "all",
            "oneuptime-8d2e",
            "19.0.0",
            now + ChronoDuration::seconds(3)
        )
        .await,
        vec![PROCESS_STARTED, VERSION_CHANGED]
    );
    let started: Value = sqlx::query_scalar(
        "SELECT row_to_json(e) FROM \"InstanceChangeEvent\" e \
          WHERE \"kind\" = 'process-started' AND \"appVersion\" = '19.0.0'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        started["summary"],
        "A all process started on oneuptime-8d2e, running 19.0.0."
    );
    assert_eq!(
        started["metadata"],
        json!({ "role": "all", "hostname": "oneuptime-8d2e" })
    );
    assert_eq!(started["dedupeKey"], Value::Null);
    let changed: Value = sqlx::query_scalar(
        "SELECT row_to_json(e) FROM \"InstanceChangeEvent\" e WHERE \"kind\" = 'version-changed'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        changed["summary"],
        "The version changed from 18.8.0 to 19.0.0."
    );
    assert_eq!(changed["appVersion"], "19.0.0");
    assert_eq!(changed["actorUserId"], Value::Null);
    assert_eq!(changed["version"], 1);
    assert_eq!(
        changed["metadata"],
        json!({ "fromVersion": "18.8.0", "role": "all", "hostname": "oneuptime-8d2e" })
    );
    assert_eq!(
        changed["dedupeKey"],
        format!("version-changed:{}:19.0.0", last.event_id)
    );
    // The next process of 19.0.0 compares with what the upgrade recorded.
    assert_eq!(
        record_process_started(
            &pool,
            "worker",
            "oneuptime-worker-8d2e",
            "19.0.0",
            now + ChronoDuration::seconds(4)
        )
        .await,
        vec![PROCESS_STARTED]
    );

    // Two processes that read the same last version write the change once.
    let last = read_last_version(&pool).await?.ok_or("a last version")?;
    let first = process_started_changes("all", "a", "19.1.0", Some(&last), now);
    let second = process_started_changes("all", "b", "19.1.0", Some(&last), now);
    assert!(write_instance_change_event(&pool, first.last().ok_or("a change")?).await?);
    assert!(!write_instance_change_event(&pool, second.last().ok_or("a change")?).await?);

    // Without the change log, nothing is written and nothing fails.
    sqlx::query("DROP TABLE \"InstanceChangeEvent\"")
        .execute(&pool)
        .await?;
    assert!(
        record_process_started(&pool, "all", "oneuptime-7c9d", "19.2.0", now)
            .await
            .is_empty()
    );
    pool.close().await;
    Ok(())
}

/// A stand-in for the app's check that a master admin's session confirmed
/// it's theirs: confirming, or refusing as `ou-domain-core` refuses, and
/// keeping whom it was asked about.
#[derive(Debug)]
struct Confirmations {
    confirms: bool,
    asked: Mutex<Vec<(Option<String>, Option<String>)>>,
}

impl Confirmations {
    fn confirming() -> Self {
        Self {
            confirms: true,
            asked: Mutex::new(Vec::new()),
        }
    }

    fn refusing() -> Self {
        Self {
            confirms: false,
            asked: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait::async_trait]
impl ou_admin::health_actions::SessionConfirmation for Confirmations {
    async fn assert_confirmed(
        &self,
        user_id: Option<&str>,
        session_id: Option<&str>,
    ) -> Result<(), ou_admin::health_actions::SessionRefusal> {
        self.asked
            .lock()
            .push((user_id.map(str::to_string), session_id.map(str::to_string)));
        if self.confirms {
            return Ok(());
        }
        let mut details = serde_json::Map::new();
        details.insert(
            "refusalCode".to_string(),
            json!("reauthentication_required"),
        );
        details.insert("reauthenticationPurpose".to_string(), json!("AdminChange"));
        Err(ou_admin::health_actions::SessionRefusal {
            code: ou_wire::ExceptionCode::BadDataException,
            message: "Confirm it's you before you make this change, then try again.".to_string(),
            details,
        })
    }
}

/// A stand-in for the server's test email: no provider is ever reached. It
/// answers `result`, and keeps whom it was sent to.
#[derive(Debug)]
struct StandInTestEmail {
    result: &'static str,
    sent_to: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl ou_admin::health_actions::ServerTestEmail for StandInTestEmail {
    async fn send_test_email(&self, to: &str) -> Result<Value, String> {
        self.sent_to.lock().push(to.to_string());
        match self.result {
            "accepted" => Ok(json!({
                "channel": "email", "result": "accepted", "to": to,
                "sentThrough": "smtp.example.com", "message": null,
            })),
            _ => Ok(json!({
                "channel": "email", "result": "not-set-up", "to": to,
                "sentThrough": null,
                "message": "Nothing is set up for email.",
            })),
        }
    }
}

/// The Instance Logs rows of `event_type`: status, message and values.
async fn health_log_rows(
    pool: &PgPool,
    event_type: &str,
) -> Result<Vec<(String, String, Value)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "status", "message", COALESCE("messageValues", '{}'::jsonb)
           FROM "InstanceHealthLog" WHERE "eventType" = $1 ORDER BY "createdAt" ASC"#,
    )
    .bind(event_type)
    .fetch_all(pool)
    .await
}

/// OneUptime Health's fixes run as Node's do (`AdminHealthActions`): only
/// once the master admin's own session confirmed it's theirs, after what
/// this server cannot run is refused; the test email to the master admin
/// who pressed it, the pending migrations started once, and ENCRYPTION_SECRET
/// adopted as the database's key - each recorded in Instance Logs.
#[tokio::test]
async fn health_fixes_wait_for_the_session_and_then_really_run() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    sqlx::query(r#"UPDATE "GlobalConfig" SET "clickhouseDataPruningEnabled" = false"#)
        .execute(&pool)
        .await?;
    let master_id = Uuid::new_v4();
    let mailless_id = Uuid::new_v4();
    // `User.email` is required: an empty one is no address to send to.
    for (id, email) in [(master_id, "mara@example.test"), (mailless_id, "")] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "createdAt", "updatedAt", "version", "email", "slug", "isMasterAdmin")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, true)"#,
        )
        .bind(id)
        .bind(email)
        .bind(format!("user-{id}"))
        .execute(&pool)
        .await?;
    }
    let auth = Arc::new(InMemoryAuthResolver::new("health-fixes-jwt-secret"));
    let exp = Some((Utc::now() + ChronoDuration::hours(1)).timestamp());
    let bearer_of = |user: Uuid, session: &str| -> Result<String, Box<dyn std::error::Error>> {
        Ok(format!(
            "Bearer {}",
            auth.sign_user_jwt(&UserSessionClaims {
                user_id: user.to_string(),
                session_id: Some(session.to_string()),
                is_master_admin: true,
                exp,
            })?
        ))
    };
    let master = bearer_of(master_id, "sess-mara")?;
    let mailless = bearer_of(mailless_id, "sess-mailless")?;
    let as_master = [("authorization", master.as_str())];
    let as_mailless = [("authorization", mailless.as_str())];
    let pruning = json!({ "triggerPercent": 85, "targetPercent": 70 });
    let pruning_on = |pool: PgPool| async move {
        sqlx::query_scalar::<_, bool>(
            r#"SELECT "clickhouseDataPruningEnabled" FROM "GlobalConfig" LIMIT 1"#,
        )
        .fetch_one(&pool)
        .await
    };

    // No check of the session: nothing runs unasked.
    let unasked = build_admin_router(
        base_admin_state(pool.clone())
            .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>),
    );
    let (st, _, body) = send(
        &unasked,
        Method::POST,
        "/api/admin/health/actions/enable-clickhouse-pruning",
        &as_master,
        Some(pruning.clone()),
    )
    .await?;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(
        body["error"],
        ou_admin::health_actions::SESSION_CONFIRMATION_UNAVAILABLE
    );
    assert!(!pruning_on(pool.clone()).await?);

    // A session that did not confirm it's theirs is asked to, with the code
    // the Admin Dashboard prompts on, and nothing is done.
    let refusing = Arc::new(Confirmations::refusing());
    let refused_router = build_admin_router(
        base_admin_state(pool.clone())
            .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
            .with_session_confirmation(Arc::clone(&refusing) as _),
    );
    let (st, _, body) = send(
        &refused_router,
        Method::POST,
        "/api/admin/health/actions/enable-clickhouse-pruning",
        &as_master,
        Some(pruning.clone()),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["error"],
        "Confirm it's you before you make this change, then try again."
    );
    assert_eq!(body["refusalCode"], "reauthentication_required");
    assert_eq!(body["reauthenticationPurpose"], "AdminChange");
    assert!(!pruning_on(pool.clone()).await?);
    assert_eq!(
        refusing.asked.lock().clone(),
        vec![(Some(master_id.to_string()), Some("sess-mara".to_string()))]
    );
    assert!(health_log_rows(&pool, "ClickHousePruningTurnedOn")
        .await?
        .is_empty());
    // What this server cannot run is refused before anyone is asked.
    let (st, _, body) = send(
        &refused_router,
        Method::POST,
        "/api/admin/health/actions/rerun-pending-migrations",
        &as_master,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["error"],
        ou_admin::admin_health_routes::MIGRATIONS_APPLIED_BY_A_JOB
    );
    let rotating = build_admin_router(
        AdminState::new(
            pool.clone(),
            AdminSettings {
                host: "admin.example.test".to_string(),
                encryption: EncryptionSecrets::new("new-key", Some("old-key".to_string())),
            },
            AdminServices {
                cluster_key: Arc::new(ClusterKeyAuthorization::new(
                    Some("test-cluster-key".to_string()),
                    "test-signing-key",
                    Arc::new(WrongClusterKeyLimit::new(Arc::new(
                        InMemoryRateLimitStore::new(),
                    ))),
                    ClientIpResolver::new(1),
                )),
                rate_limit_store: None,
                client_ip: ClientIpResolver::new(1),
                installation_health: None,
            },
        )
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
        .with_session_confirmation(Arc::clone(&refusing) as _),
    );
    let (st, _, body) = send(
        &rotating,
        Method::POST,
        "/api/admin/health/actions/adopt-encryption-secret",
        &as_master,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["error"],
        ou_ops::encryption_secret::ADOPTION_REFUSED_WHILE_ROTATING_MESSAGE
    );
    assert_eq!(refusing.asked.lock().len(), 1);

    // Confirmed: the test email goes to the master admin who pressed it.
    let accepted = Arc::new(StandInTestEmail {
        result: "accepted",
        sent_to: Mutex::new(Vec::new()),
    });
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let release = Arc::new(tokio::sync::Notify::new());
    let runner = {
        let runs = Arc::clone(&runs);
        let release = Arc::clone(&release);
        ou_admin::health_actions::MigrationsRunner::new(move || {
            let runs = Arc::clone(&runs);
            let release = Arc::clone(&release);
            Box::pin(async move {
                runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                release.notified().await;
                Ok("{}".to_string())
            })
        })
    };
    let state = base_admin_state(pool.clone())
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
        .with_session_confirmation(Arc::new(Confirmations::confirming()))
        .with_test_email(Arc::clone(&accepted) as _)
        .with_migrations_runner(runner);
    let migration_run = state.migration_run().clone();
    let router = build_admin_router(state);
    let (st, _, body) = send(
        &router,
        Method::POST,
        "/api/admin/health/actions/send-test-email",
        &as_master,
        Some(json!({ "email": "someone-else@example.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["kind"], "send-test-email");
    assert_eq!(body["isDone"], true);
    assert_eq!(body["words"], Value::Null);
    assert_eq!(body["values"], json!({ "email": "mara@example.test" }));
    assert_eq!(body["testSend"]["result"], "accepted");
    assert_eq!(accepted.sent_to.lock().clone(), vec!["mara@example.test"]);
    let logged = health_log_rows(&pool, "TestEmailSent").await?;
    assert_eq!(logged.len(), 1);
    assert_eq!(logged[0].0, "Succeeded");
    assert_eq!(
        logged[0].1,
        format!("Master admin {master_id} sent a test email to mara@example.test from OneUptime Health, and smtp.example.com took it.")
    );
    // An account with no address is told to send one from Settings > Emails.
    let (st, _, body) = send(
        &router,
        Method::POST,
        "/api/admin/health/actions/send-test-email",
        &as_mailless,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["error"],
        "Your account has no email address to send the test to. Send one to any address from Settings > Emails."
    );
    assert_eq!(accepted.sent_to.lock().len(), 1);
    let logged = health_log_rows(&pool, "TestEmailSent").await?;
    assert_eq!(logged.len(), 2);
    assert_eq!(logged[1].0, "Failed");
    assert_eq!(
        logged[1].2["action"],
        json!({ "translatableTerm": "Send Test Email", "inSentence": false })
    );

    // With no mail server set up, nothing is sent, and it says so.
    let not_set_up = Arc::new(StandInTestEmail {
        result: "not-set-up",
        sent_to: Mutex::new(Vec::new()),
    });
    let no_mail = build_admin_router(
        base_admin_state(pool.clone())
            .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
            .with_session_confirmation(Arc::new(Confirmations::confirming()))
            .with_test_email(Arc::clone(&not_set_up) as _),
    );
    let (st, _, body) = send(
        &no_mail,
        Method::POST,
        "/api/admin/health/actions/send-test-email",
        &as_master,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["isDone"], false);
    assert!(body["words"]
        .as_str()
        .is_some_and(|words| !words.is_empty()));
    assert_eq!(body["testSend"]["result"], "not-set-up");
    let logged = health_log_rows(&pool, "TestEmailSent").await?;
    assert_eq!(logged.len(), 3);
    assert_eq!(logged[2].0, "Failed");
    assert_eq!(
        logged[2].1,
        format!("Master admin {master_id} sent a test email to mara@example.test from OneUptime Health, and nothing was sent: Nothing is set up for email.")
    );
    assert_eq!(
        logged[2].2["sentThrough"],
        json!({ "translatableTerm": "the mail server", "inSentence": true })
    );

    // The pending migrations start once, and a second press while they run
    // says so; once they end, a press runs them again.
    let (st, _, body) = send(
        &router,
        Method::POST,
        "/api/admin/health/actions/rerun-pending-migrations",
        &as_master,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["isDone"], true);
    assert!(body["words"]
        .as_str()
        .is_some_and(|words| !words.is_empty()));
    let started_words = body["words"].clone();
    tokio::time::timeout(Duration::from_secs(10), async {
        while runs.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    let (st, _, body) = send(
        &router,
        Method::POST,
        "/api/admin/health/actions/rerun-pending-migrations",
        &as_master,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["isDone"], true);
    assert_ne!(body["words"], started_words);
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    let logged = health_log_rows(&pool, "PendingMigrationsRun").await?;
    assert_eq!(logged.len(), 1);
    assert_eq!(logged[0].0, "Succeeded");
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(10), async {
        while migration_run.is_running() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    let (st, _, body) = send(
        &router,
        Method::POST,
        "/api/admin/health/actions/rerun-pending-migrations",
        &as_master,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["words"], started_words);
    tokio::time::timeout(Duration::from_secs(10), async {
        while runs.load(std::sync::atomic::Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    release.notify_one();

    // ENCRYPTION_SECRET made the database's key, when the one it was written
    // with is lost: the key check is written with it, once.
    sqlx::query(
        r#"INSERT INTO "InstanceEncryptionKeyCheck" ("_id", "keyCheck", "rotationKeyCheck", "version")
           VALUES ($1::uuid, $2, NULL, 1)
           ON CONFLICT ("_id") DO UPDATE SET "keyCheck" = EXCLUDED."keyCheck""#,
    )
    .bind(ou_ops::encryption_secret::KEY_CHECK_ROW_ID)
    .bind(ou_crypto::encrypt(
        ou_ops::encryption_secret::ENCRYPTION_KEY_CHECK_TEXT,
        "the-lost-key",
    ))
    .execute(&pool)
    .await?;
    // OneUptime Health says so, and offers to adopt the key it runs with
    // (`runtimeConfigFindings`, `InstallationHealthFindingActions`).
    let mismatch_of = |body: &Value| -> Option<Value> {
        body["findings"]
            .as_array()
            .and_then(|findings| {
                findings
                    .iter()
                    .find(|found| found["id"] == "encryption-secret-mismatch")
            })
            .cloned()
    };
    let (st, _, health) = send(&router, Method::GET, "/api/admin/health", &as_master, None).await?;
    assert_eq!(st, StatusCode::OK, "{health}");
    assert!(health["checked"]
        .as_array()
        .is_some_and(|checked| checked.iter().any(|check| check == "runtime-config")));
    let mismatch = mismatch_of(&health).ok_or("expected encryption-secret-mismatch")?;
    assert_eq!(mismatch["level"], "fix");
    assert_eq!(mismatch["action"]["kind"], "adopt-encryption-secret");
    let (st, _, body) = send(
        &router,
        Method::POST,
        "/api/admin/health/actions/adopt-encryption-secret",
        &as_master,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["isDone"], true);
    assert_eq!(body["values"], json!({ "seconds": "20" }));
    let (_, _, health) = send(&router, Method::GET, "/api/admin/health", &as_master, None).await?;
    assert_eq!(mismatch_of(&health), None, "{health}");
    assert_eq!(body["adoption"]["isWritten"], true);
    assert_eq!(body["adoption"]["isComplete"], true);
    assert!(body["adoption"]["undecryptable"].is_array());
    let adopted_words = body["words"].clone();
    let check: String = sqlx::query_scalar(
        r#"SELECT "keyCheck" FROM "InstanceEncryptionKeyCheck" WHERE "_id" = $1::uuid"#,
    )
    .bind(ou_ops::encryption_secret::KEY_CHECK_ROW_ID)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ou_crypto::decrypt_strict(&check, "enc-secret").as_deref(),
        Some(ou_ops::encryption_secret::ENCRYPTION_KEY_CHECK_TEXT)
    );
    let logged = health_log_rows(&pool, "EncryptionSecretAdopted").await?;
    assert_eq!(logged.len(), 1);
    assert_eq!(logged[0].0, "Succeeded");
    assert!(
        logged[0].2["undecryptable"].is_number(),
        "{:?}",
        logged[0].2
    );
    // Pressed again, it already is the key: nothing changes, nothing is recorded.
    let (st, _, body) = send(
        &router,
        Method::POST,
        "/api/admin/health/actions/adopt-encryption-secret",
        &as_master,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["isDone"], false);
    assert_ne!(body["words"], adopted_words);
    assert_eq!(body["adoption"]["isWritten"], false);
    assert_eq!(
        health_log_rows(&pool, "EncryptionSecretAdopted")
            .await?
            .len(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn global_probes_that_stopped_are_read_with_what_they_leave_of_their_monitors() -> TestResult
{
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug") VALUES ($1, NOW(), NOW(), 1, 'Probes Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("probes-{}", &project_id.simple().to_string()[..8]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "color", "priority") VALUES ($1, NOW(), NOW(), 1, $2, 'Operational', 'operational', '#00ff00', 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let (only_eu, both) = (Uuid::new_v4(), Uuid::new_v4());
    for (monitor, slug) in [(only_eu, "only-eu"), (both, "both")] {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId") VALUES ($1, NOW(), NOW(), 1, $2, $3, $3, 'Website', $4)"#,
        )
        .bind(monitor)
        .bind(project_id)
        .bind(slug)
        .bind(status_id)
        .execute(&pool)
        .await?;
    }
    let (us, eu, never, old) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    sqlx::query(
        r#"
        INSERT INTO "Probe" ("_id", "createdAt", "updatedAt", "version", "key", "name", "slug", "probeVersion", "isGlobalProbe", "connectionStatus", "lastAlive")
        VALUES ($1, NOW(), NOW(), 1, 'k1', 'Probe-US', 'probe-us', '18.7.0', true, 'connected', NOW()),
               ($2, NOW(), NOW(), 1, 'k2', 'Probe-EU', 'probe-eu', '18.7.0', true, 'disconnected', NOW() - INTERVAL '10 minutes'),
               ($3, NOW(), NOW(), 1, 'k3', 'Never', 'never', '18.7.0', true, 'disconnected', NULL),
               ($4, NOW(), NOW(), 1, 'k4', 'Old key', 'old-key', '18.7.0', true, 'disconnected', NOW() - INTERVAL '40 days')
        "#,
    )
    .bind(us)
    .bind(eu)
    .bind(never)
    .bind(old)
    .execute(&pool)
    .await?;
    // The EU probe checks both monitors; the US probe, which reports, one of them.
    for (probe, monitor) in [(eu, only_eu), (eu, both), (us, both)] {
        sqlx::query(
            r#"INSERT INTO "MonitorProbe" ("_id", "createdAt", "updatedAt", "version", "projectId", "probeId", "monitorId", "isEnabled")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(probe)
        .bind(monitor)
        .execute(&pool)
        .await?;
    }

    let facts = ou_admin::global_probes_disconnected::read_global_probes_disconnected(
        &pool,
        chrono::Utc::now(),
    )
    .await?;
    assert_eq!(
        facts
            .reporting
            .iter()
            .map(|probe| probe.id)
            .collect::<Vec<_>>(),
        vec![us]
    );
    // Never reported: not stopped; a month silent with no monitor: a row left behind.
    assert_eq!(facts.disconnected.len(), 1, "{facts:?}");
    let stopped = &facts.disconnected[0];
    assert_eq!((stopped.id, stopped.name.as_str()), (eu, "Probe-EU"));
    assert_eq!((stopped.monitors, stopped.unchecked), (2, 1));
    Ok(())
}

/// OneUptime Health > Capacity (#14868): `GET /api/admin/health/capacity`
/// answers each limit judged from the server, in the keys the page parses
/// (`InstanceCapacityUtil.parseAnswer`), with its trend and forecast from
/// the Workers' hourly samples and its notification's hysteresis.
#[tokio::test]
async fn the_capacity_page_reads_each_limit_with_its_trend_and_when_it_runs_out() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    // A global probe that checks twelve monitors, eleven of them late.
    let project_id = Uuid::new_v4();
    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug") VALUES ($1, NOW(), NOW(), 1, 'Capacity Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("capacity-{}", &project_id.simple().to_string()[..8]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "color", "priority") VALUES ($1, NOW(), NOW(), 1, $2, 'Operational', 'operational', '#00ff00', 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "createdAt", "updatedAt", "version", "key", "name", "slug", "probeVersion", "isGlobalProbe", "connectionStatus", "lastAlive")
           VALUES ($1, NOW(), NOW(), 1, 'cap-k1', 'Probe-EU', 'probe-eu', '18.7.0', true, 'connected', NOW())"#,
    )
    .bind(probe_id)
    .execute(&pool)
    .await?;
    for index in 0..12 {
        let monitor = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId") VALUES ($1, NOW(), NOW(), 1, $2, $3, $3, 'Website', $4)"#,
        )
        .bind(monitor)
        .bind(project_id)
        .bind(format!("monitor-{index}"))
        .bind(status_id)
        .execute(&pool)
        .await?;
        let next_ping = if index < 11 {
            Utc::now() - ChronoDuration::minutes(10)
        } else {
            Utc::now() + ChronoDuration::minutes(1)
        };
        sqlx::query(
            r#"INSERT INTO "MonitorProbe" ("_id", "createdAt", "updatedAt", "version", "projectId", "probeId", "monitorId", "isEnabled", "nextPingAt")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, true, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(probe_id)
        .bind(monitor)
        .bind(next_ping)
        .execute(&pool)
        .await?;
    }
    // A Worker job waiting for 15 minutes.
    let jobs = PgJobQueue::new(pool.clone());
    jobs.ensure_schema().await?;
    jobs.enqueue(&EnqueueJob::new("Worker", json!({ "jobName": "Capacity" })))
        .await?;
    sqlx::query(r#"UPDATE "ou_jobs" SET "available_at" = NOW() - INTERVAL '15 minutes' WHERE "queue" = 'Worker'"#)
        .execute(&pool)
        .await?;
    // The Workers' hourly samples of PostgreSQL's connections: one more a day.
    for days_ago in 0..5_i64 {
        sqlx::query(
            r#"INSERT INTO "InstanceCapacitySample" ("_id", "createdAt", "updatedAt", "version", "check", "scope", "value", "limit", "sampledAt")
               VALUES ($1, NOW(), NOW(), 1, 'postgres-connections', 'postgres', $2, 1000, $3)"#,
        )
        .bind(Uuid::new_v4())
        .bind(20.0 - days_ago as f64)
        .bind(Utc::now() - ChronoDuration::days(days_ago) - ChronoDuration::minutes(5))
        .execute(&pool)
        .await?;
    }
    // The global probes' notification is open: their monitors stay near the
    // limit down to 2% late.
    sqlx::query(
        r#"INSERT INTO "InstanceHealthLog" ("_id", "createdAt", "updatedAt", "version", "eventType", "status", "message")
           VALUES ($1, NOW() - INTERVAL '1 hour', NOW(), 1, 'ProbeBacklogNotification', 'NotificationActive', 'Probes behind'),
                  ($2, NOW() - INTERVAL '2 hours', NOW(), 1, 'ValkeyCapacityNotification', 'NotificationActive', 'Valkey'),
                  ($3, NOW() - INTERVAL '1 hour', NOW(), 1, 'ValkeyCapacityNotification', 'Resolved', 'Valkey')"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    let before = ou_admin::instance_capacity_read::read_near_limit_before(&pool)
        .await
        .ok_or("the instance health log")?;
    assert_eq!(
        before.get(&ou_admin::instance_capacity::CapacityCheck::ProbeBacklog),
        Some(&true)
    );
    // Its last row is resolved: closed.
    assert_eq!(
        before.get(&ou_admin::instance_capacity::CapacityCheck::ValkeyMemory),
        Some(&false)
    );

    let auth = Arc::new(InMemoryAuthResolver::new("capacity-jwt-secret"));
    let state = base_admin_state(pool.clone())
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>);
    let router = build_admin_router(state);
    let (_, bearer) = signed_in_master_admin(&pool, &auth).await?;
    let (status, text, body) = send(
        &router,
        Method::GET,
        "/api/admin/health/capacity",
        &[("authorization", bearer.as_str())],
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(
        body["checkedAt"]
            .as_str()
            .is_some_and(|at| at.ends_with('Z')),
        "{body}"
    );
    let results = body["results"].as_array().ok_or("results")?;
    assert_eq!(
        results
            .iter()
            .map(|result| result["check"].clone())
            .collect::<Vec<_>>(),
        vec![
            json!("valkey-memory"),
            json!("queue-backlog"),
            json!("postgres-connections"),
            json!("postgres-disk"),
            json!("clickhouse-disk"),
            json!("probe-backlog"),
        ]
    );

    // No Valkey attached: Unknown, never healthy.
    assert_eq!(results[0]["state"], "unknown", "{body}");
    assert!(results[0].get("valkey").is_none());

    // The Worker queue's job has waited past its ten minutes.
    assert_eq!(results[1]["state"], "near-limit", "{body}");
    assert_eq!(results[1]["queue"]["queue"], "Worker");
    assert!(results[1]["queue"]["oldestWaitingMs"]
        .as_f64()
        .is_some_and(|waited| waited >= 15.0 * 60.0 * 1000.0));
    assert_eq!(results[1]["setting"], "workers");
    assert_eq!(results[1]["queueJobsRunBy"], "app");

    // PostgreSQL's connections, read live, with their 30 days and when they run out.
    assert_eq!(results[2]["state"], "healthy", "{body}");
    assert!(results[2]["postgres"]["max"]
        .as_f64()
        .is_some_and(|max| max > 0.0));
    assert_eq!(
        results[2]["trend"].as_array().map(Vec::len),
        Some(5),
        "{body}"
    );
    assert_eq!(results[2]["forecast"]["basis"], "samples", "{body}");
    assert_eq!(results[2]["forecast"]["perDay"], 1.0, "{body}");

    // The install does not tell PostgreSQL's volume: nothing to measure.
    assert_eq!(results[3]["state"], "unknown");
    assert_eq!(results[3]["isNotApplicable"], true);

    // No ClickHouse attached: Unknown, at the page's default line.
    assert_eq!(results[4]["state"], "unknown");
    assert_eq!(results[4]["nearLimitPercent"], 80.0);

    // Eleven of the probe's twelve monitors are late.
    assert_eq!(results[5]["state"], "near-limit", "{body}");
    assert_eq!(results[5]["probe"]["probeName"], "Probe-EU");
    assert_eq!(results[5]["probe"]["probeId"], probe_id.to_string());
    assert_eq!(results[5]["probe"]["monitors"], 12.0);
    assert_eq!(results[5]["probe"]["late"], 11.0);
    assert_eq!(results[5]["connectedProbes"], 1);
    assert_eq!(results[5]["setting"], "probe-capacity");

    // One late of twelve: below the 10% line, but the open notification
    // holds it near the limit until fewer than 2% are late.
    sqlx::query(
        r#"UPDATE "MonitorProbe" SET "nextPingAt" = NOW() + INTERVAL '1 minute'
            WHERE "_id" IN (SELECT "_id" FROM "MonitorProbe" WHERE "probeId" = $1 AND "nextPingAt" <= NOW() LIMIT 10)"#,
    )
    .bind(probe_id)
    .execute(&pool)
    .await?;
    let (_, _, held) = send(
        &router,
        Method::GET,
        "/api/admin/health/capacity",
        &[("authorization", bearer.as_str())],
        None,
    )
    .await?;
    assert_eq!(held["results"][5]["probe"]["late"], 1.0, "{held}");
    assert_eq!(held["results"][5]["state"], "near-limit", "{held}");
    Ok(())
}

/// OneUptime Health > Capacity plan (#14868): `GET /api/admin/health/capacity/plan`
/// reads the telemetry the metering job counted in `TelemetryUsageBilling`,
/// the monitors and probes and the capacity checks, and answers the plan in
/// the keys the page parses (`CapacityPlanUtil.parse`).
#[tokio::test]
async fn the_capacity_plan_reads_the_telemetry_counted_and_names_the_profile_that_fits(
) -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug") VALUES ($1, NOW(), NOW(), 1, 'Plan Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("plan-{}", &project_id.simple().to_string()[..8]))
    .execute(&pool)
    .await?;
    // Five complete days of 20 GB each, kept 15 days; today's is not counted yet.
    let today = Utc::now()
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map(|midnight| midnight.and_utc())
        .ok_or("today's midnight")?;
    for days_ago in 0..=5_i64 {
        sqlx::query(
            r#"INSERT INTO "TelemetryUsageBilling" ("_id", "createdAt", "updatedAt", "version", "projectId", "day", "productType", "retainTelemetryDataForDays", "dataIngestedInGB", "totalCostInUSD", "primaryEntityId")
               VALUES ($1, $2, NOW(), 1, $3, $4, 'Logs', 15, 20, 0, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(today - ChronoDuration::days(days_ago))
        .bind(project_id)
        .bind((today - ChronoDuration::days(days_ago)).format("%Y-%m-%d").to_string())
        .bind(project_id)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "createdAt", "updatedAt", "version", "key", "name", "slug", "probeVersion", "isGlobalProbe", "connectionStatus", "lastAlive")
           VALUES ($1, NOW(), NOW(), 1, 'plan-k1', 'Probe-EU', 'probe-eu', '18.7.0', true, 'connected', NOW())"#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    let auth = Arc::new(InMemoryAuthResolver::new("plan-jwt-secret"));
    let state = base_admin_state(pool.clone())
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>);
    let router = build_admin_router(state);
    let (_, bearer) = signed_in_master_admin(&pool, &auth).await?;
    let (status, text, plan) = send(
        &router,
        Method::GET,
        "/api/admin/health/capacity/plan",
        &[("authorization", bearer.as_str())],
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{text}");
    let telemetry = &plan["measured"]["telemetry"];
    assert_eq!(telemetry["days"], 5, "{plan}");
    assert_eq!(telemetry["totalGb"], 100.0, "{plan}");
    assert_eq!(telemetry["perDayGb"], 20.0, "{plan}");
    assert_eq!(telemetry["busiestDayGb"], 20.0, "{plan}");
    assert_eq!(telemetry["retentionDays"], 15.0, "{plan}");
    assert_eq!(plan["measured"]["monitors"], 0, "{plan}");
    assert_eq!(
        plan["measured"]["probes"],
        json!({"total": 1, "connected": 1})
    );
    // How this server was installed could not be told: the profile that fits,
    // and the change for each install.
    assert_eq!(plan["install"]["kind"], "unknown");
    assert_eq!(plan["isCurrentKnown"], false);
    assert_eq!(plan["telemetryProfile"], "medium");
    assert_eq!(plan["recommended"], "medium");
    assert_eq!(plan["reason"], "current-unknown");
    assert_eq!(
        plan["fits"][0],
        json!({"resource": "telemetry", "fit": "ok"})
    );
    assert_eq!(plan["fits"][1]["resource"], "clickhouse-disk");
    assert_eq!(plan["disk"]["basis"], "formula");
    let kinds: Vec<Value> = plan["changes"]
        .as_array()
        .ok_or("changes")?
        .iter()
        .map(|change| change["kind"].clone())
        .collect();
    assert_eq!(
        kinds,
        vec![json!("helm-upgrade"), json!("config-env")],
        "{plan}"
    );
    assert_eq!(plan["changes"][0]["isForEitherInstall"], true);
    assert!(plan["changes"][0]["code"]
        .as_str()
        .is_some_and(|code| code.contains("--set scale=medium")));

    // A Docker Compose server that runs the scale overlay's tiers (#15298):
    // docker-compose.base.yml and the overlay tell the app how npm start ran
    // Compose, and the plan finds medium runs, with nothing to change.
    let compose_env = EnvSource::from_pairs([
        ("INSTALLED_WITH", "docker-compose"),
        (
            "ONEUPTIME_COMPOSE_FILE",
            "docker-compose.yml:docker-compose.scale.yml",
        ),
        (
            "ONEUPTIME_COMPOSE_PROFILES",
            "worker,critical-worker,telemetry-writer,pgbouncer",
        ),
        ("ONEUPTIME_COMPOSE_PATH_SEPARATOR", ""),
        ("ONEUPTIME_COMPOSE_SCALE_OVERLAY", "true"),
        ("DISABLE_QUEUE_WORKERS", "true"),
        ("WORKER_QUEUES", "-critical"),
        ("TELEMETRY_WRITER_URL", "http://telemetry-writer:3002"),
        ("DATABASE_HOST", "pgbouncer"),
    ]);
    let compose_state = base_admin_state(pool.clone())
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
        .with_health_settings(ou_admin::HealthSettings::from_env(&compose_env, false));
    let (status, text, plan) = send(
        &build_admin_router(compose_state),
        Method::GET,
        "/api/admin/health/capacity/plan",
        &[("authorization", bearer.as_str())],
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(plan["install"]["kind"], "docker-compose", "{plan}");
    assert_eq!(
        plan["install"]["compose"],
        json!({
            "composeFile": "docker-compose.yml:docker-compose.scale.yml",
            "composeProfiles": "worker,critical-worker,telemetry-writer,pgbouncer",
            "pathSeparator": null,
            "hasScaleOverlay": true,
            "tiersHandedWork": ["worker", "critical-worker", "telemetry-writer", "pgbouncer"],
        })
    );
    assert_eq!(plan["isCurrentKnown"], true, "{plan}");
    assert_eq!(plan["current"], "medium", "{plan}");
    assert_eq!(plan["recommended"], "medium", "{plan}");
    assert_eq!(plan["changes"], json!([]), "{plan}");

    // The stock Docker Compose install, which runs small, takes the 20 GB a day
    // too: past the tier it starts at, with nothing on it short, it stays (#13095).
    let stock_env = EnvSource::from_pairs([("INSTALLED_WITH", "docker-compose")]);
    let stock_state = base_admin_state(pool.clone())
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
        .with_health_settings(ou_admin::HealthSettings::from_env(&stock_env, false));
    let (status, text, plan) = send(
        &build_admin_router(stock_state),
        Method::GET,
        "/api/admin/health/capacity/plan",
        &[("authorization", bearer.as_str())],
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(plan["current"], "small", "{plan}");
    assert_eq!(plan["recommended"], "small", "{plan}");
    assert_eq!(plan["reason"], "fits", "{plan}");
    assert_eq!(
        plan["fits"][0],
        json!({"resource": "telemetry", "fit": "tight"})
    );
    assert_eq!(plan["measured"]["isTelemetryRefused"], false, "{plan}");
    assert_eq!(plan["changes"], json!([]), "{plan}");
    Ok(())
}

/// The server's settings, as a test hands them to the Network check.
#[derive(Debug)]
struct NetworkSettingsOf(ou_admin::network_targets::NetworkCheckSettings);

#[async_trait::async_trait]
impl ou_admin::network_targets::NetworkSettingsSource for NetworkSettingsOf {
    async fn read(&self) -> Result<ou_admin::network_targets::NetworkCheckSettings, String> {
        Ok(self.0.clone())
    }
}

/// The Network check runs on the admin's POST, for the hosts the settings use,
/// and answers Node's `{ result, page }` (#14868): a host that answers is
/// reachable with the time it took, one that refuses is a finding of the
/// Outbound part, titled by the feature it is for. What it found is kept, so
/// the page's GET reads it back without checking again.
#[tokio::test]
async fn the_network_check_reaches_each_host_the_settings_use_and_the_page_reads_it() -> TestResult
{
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let master_id = seed_master_admin(&pool).await?;
    let auth = Arc::new(InMemoryAuthResolver::new("network-jwt-secret"));
    let master_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        session_id: Some("sess-network".to_string()),
        is_master_admin: true,
        exp: Some((Utc::now() + ChronoDuration::hours(1)).timestamp()),
    })?;
    let auth_hdr = format!("Bearer {master_jwt}");
    // One host that answers, and one that refuses: a port nothing listens on.
    let open = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let open_port = open.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((socket, _)) = open.accept().await {
            drop(socket);
        }
    });
    let closed_port = ou_runtime::testing::port_of_its_own()?;
    let settings = ou_admin::network_targets::NetworkCheckSettings {
        update_check_url: Some(format!("http://127.0.0.1:{open_port}/releases")),
        llm_base_urls: vec![format!("http://127.0.0.1:{closed_port}/v1")],
        ..ou_admin::network_targets::NetworkCheckSettings::default()
    };
    let cache: Arc<dyn CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(64));
    let router = build_admin_router(
        base_admin_state(pool.clone())
            .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
            .with_cache(Arc::clone(&cache))
            .with_network_settings(Arc::new(NetworkSettingsOf(settings))),
    );
    let headers = [("authorization", auth_hdr.as_str())];

    let (st, _, checked) = send(
        &router,
        Method::POST,
        "/api/admin/health/network",
        &headers,
        Some(json!({ "address": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{checked}");
    let hosts = checked["result"]["hosts"].as_array().ok_or("hosts")?;
    assert_eq!(hosts.len(), 2, "{checked}");
    let updates = &hosts[0];
    assert_eq!(updates["service"], "updates");
    assert_eq!(updates["host"], "127.0.0.1");
    assert_eq!(updates["port"], open_port);
    assert_eq!(updates["isTls"], false);
    assert_eq!(updates["outcome"], "reachable", "{checked}");
    assert!(updates["latencyMs"].is_u64(), "{updates}");
    assert_eq!(updates["addresses"], json!(["127.0.0.1"]));
    let ai = &hosts[1];
    assert_eq!(ai["service"], "ai");
    assert_eq!(ai["outcome"], "refused", "{checked}");
    assert_eq!(ai["error"], "ECONNREFUSED");
    // The page, built around it: the Outbound part's finding, in the catalogue's words.
    let page = &checked["page"];
    assert_eq!(page["network"], checked["result"]);
    assert_eq!(page["address"], Value::Null);
    // HTTP_PROTOCOL is http unless set.
    assert_eq!(page["publicAddress"], "http://admin.example.test");
    let outbound = page["findings"]["outbound"].as_array().ok_or("outbound")?;
    assert_eq!(outbound.len(), 1, "{page}");
    assert_eq!(
        outbound[0]["id"],
        format!("network-unreachable-ai-127.0.0.1-{closed_port}")
    );
    assert_eq!(outbound[0]["title"], "LLM provider");
    assert_eq!(outbound[0]["level"], "warn");
    assert_eq!(
        outbound[0]["sentence"],
        format!("OneUptime could not connect to 127.0.0.1 on port {closed_port}: the connection was refused.")
    );
    assert!(page["visitors"]["trustedProxyHops"].is_u64(), "{page}");
    assert_eq!(page["visitors"]["windowDays"], 30);
    assert_eq!(page["customDomains"]["total"], 0, "{page}");

    // Kept: the page's GET reads what the check found, never a new one.
    let (st, _, read) = send(
        &router,
        Method::GET,
        "/api/admin/health/network",
        &headers,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(read["result"], checked["result"]);
    assert_eq!(
        read["page"]["findings"]["outbound"],
        page["findings"]["outbound"]
    );
    let kept = cache
        .get(ou_admin::network_check::NETWORK_CHECK_CACHE_KEY)
        .await?
        .ok_or("the check was not kept")?;
    assert!(kept.contains("\"outcome\":\"refused\""), "{kept}");
    Ok(())
}

/// OneUptime behind an Nginx that passes no Upgrade header on and takes bodies of 1 MB at
/// most, as one stand-in on 127.0.0.1: it answers the readiness proof as OneUptime does, with
/// the visitor's address and the ingress's in X-Forwarded-For, a WebSocket request without its
/// Upgrade header as engine.io does, and a larger body with Nginx's own 413 page.
async fn one_uptime_behind_a_small_nginx() -> Result<u16, std::io::Error> {
    use axum::extract::Path;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};

    async fn proof(Path(proof): Path<String>, headers: axum::http::HeaderMap) -> impl IntoResponse {
        let host = headers
            .get(header::HOST)
            .and_then(|host| host.to_str().ok())
            .map(|host| host.rsplit_once(':').map_or(host, |(name, _)| name))
            .unwrap_or_default()
            .to_string();
        (
            [(header::SERVER, "nginx/1.24.0")],
            axum::Json(json!({
                "proof": proof,
                "request": {
                    "host": host,
                    "isHttps": false,
                    "forwardedFor": 2,
                    "proxyHeaders": [],
                    "via": null,
                },
            })),
        )
    }
    async fn body(headers: axum::http::HeaderMap) -> impl IntoResponse {
        // Refused before it is read, as Nginx refuses a body over client_max_body_size.
        let length = headers
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        if length > 1_000_000 {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                [(header::SERVER, "nginx/1.24.0")],
                "<html><body><center><h1>413 Request Entity Too Large</h1></center><hr><center>nginx/1.24.0</center></body></html>".to_string(),
            );
        }
        (
            StatusCode::OK,
            [(header::SERVER, "nginx/1.24.0")],
            "{}".to_string(),
        )
    }
    async fn realtime() -> impl IntoResponse {
        (
            StatusCode::BAD_REQUEST,
            [(header::SERVER, "nginx/1.24.0")],
            axum::Json(json!({ "code": 3, "message": "Bad request" })),
        )
    }
    let app = Router::new()
        .route(
            "/status-page-api/custom-domain-readiness/{proof}",
            get(proof),
        )
        .route(
            "/api/status-page/custom-domain-readiness/{proof}",
            post(body),
        )
        .route("/realtime/socket/", get(realtime));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(port)
}

/// The address check, asked for by the doctors with the cluster key, opens HOST as a visitor
/// does and answers Node's `{ result, findings }` (#15383): through an Nginx that drops the
/// Upgrade header and refuses bodies over 1 MB, WebSockets and the 5 MB body do not get
/// through, and each finding says Nginx's fix. What it found is kept for a day: Network &
/// domains reads it back in Your address, and its Run again (`{ address: true }`) runs it again
/// beside the Network check.
#[tokio::test]
async fn the_address_check_opens_host_as_a_visitor_does_and_the_page_reads_it() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let master_id = seed_master_admin(&pool).await?;
    let port = one_uptime_behind_a_small_nginx().await?;
    let auth = Arc::new(InMemoryAuthResolver::new("address-check-jwt-secret"));
    let master_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        session_id: Some("sess-address".to_string()),
        is_master_admin: true,
        exp: Some((Utc::now() + ChronoDuration::hours(1)).timestamp()),
    })?;
    let auth_hdr = format!("Bearer {master_jwt}");
    let cache: Arc<dyn CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(64));
    let options = AddressCheckOptions {
        allow_loopback: true,
        ..AddressCheckOptions::new(
            false,
            &format!("127.0.0.1:{port}"),
            Arc::new(|_| "0123456789abcdef0123456789abcdef.ab".to_string()),
        )
    };
    let router = build_admin_router(
        base_admin_state(pool.clone())
            .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
            .with_cache(Arc::clone(&cache))
            .with_network_settings(Arc::new(NetworkSettingsOf(
                ou_admin::network_targets::NetworkCheckSettings::default(),
            )))
            .with_address_check_options(options),
    );

    let (st, _, checked) = send(
        &router,
        Method::POST,
        "/api/admin/health/address-check",
        &[("clusterkey", "test-cluster-key")],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{checked}");
    let result = &checked["result"];
    assert_eq!(result["address"], format!("http://127.0.0.1:{port}"));
    assert_eq!(result["proxy"], "nginx", "{result}");
    assert_eq!(result["forwardedForCount"], 2);
    let step = |name: &str| {
        result["steps"]
            .as_array()
            .and_then(|steps| steps.iter().find(|step| step["step"] == name))
            .cloned()
            .unwrap_or(Value::Null)
    };
    assert_eq!(step("reach")["outcome"], "ok", "{result}");
    assert_eq!(step("host")["outcome"], "ok", "{result}");
    assert_eq!(
        (
            step("websocket")["outcome"].clone(),
            step("websocket")["reason"].clone()
        ),
        (json!("failed"), json!("upgrade-dropped"))
    );
    assert_eq!(step("request-size")["reason"], "too-large", "{result}");
    assert_eq!(step("request-size")["bytes"], 5_000_000);
    assert_eq!(step("grpc")["reason"], "not-https");
    // The findings, as the doctors print them: id, level, title, sentence and Nginx's fix.
    let findings = checked["findings"].as_array().ok_or("findings")?;
    let ids: Vec<&str> = findings
        .iter()
        .filter_map(|finding| finding["id"].as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["proxy-blocks-websocket", "proxy-limits-request-size"]
    );
    assert_eq!(findings[1]["level"], "fix");
    assert_eq!(findings[1]["title"], "Proxy");
    assert_eq!(
        findings[1]["fixSentence"],
        "In Nginx, set client_max_body_size 50M; in the server block that passes requests on to OneUptime, then reload Nginx."
    );
    assert_eq!(
        findings[1]["guidePath"],
        "/docs/self-hosted/oneuptime-health#the-proxy-in-front-of-oneuptime"
    );
    // Kept for a day, where every App server reads it.
    let kept = cache
        .get(ou_admin::address_check::ADDRESS_CHECK_CACHE_KEY)
        .await?
        .ok_or("the check was not kept")?;
    assert!(kept.contains("\"upgrade-dropped\""), "{kept}");

    // Network & domains reads it back in Your address, with its findings first.
    let headers = [("authorization", auth_hdr.as_str())];
    let (st, _, read) = send(
        &router,
        Method::GET,
        "/api/admin/health/network",
        &headers,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{read}");
    assert_eq!(read["page"]["address"], checked["result"]);
    assert_eq!(
        read["page"]["findings"]["address"][0]["id"],
        "proxy-blocks-websocket"
    );
    assert_eq!(
        read["page"]["findings"]["address"][1]["id"],
        "proxy-limits-request-size"
    );

    // Its Run again runs the address check beside the Network check: a new one, read as it ran.
    let (st, _, ran) = send(
        &router,
        Method::POST,
        "/api/admin/health/network",
        &headers,
        Some(json!({ "address": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{ran}");
    let again = &ran["page"]["address"];
    assert_eq!(again["address"], format!("http://127.0.0.1:{port}"));
    assert!(
        again["checkedAt"].as_str().unwrap_or_default()
            >= result["checkedAt"].as_str().unwrap_or_default(),
        "{again}"
    );
    assert_eq!(
        ran["page"]["findings"]["address"][0]["id"],
        "proxy-blocks-websocket"
    );
    // Without the body asking for it, the Network check runs alone and the page reads the last one.
    let (st, _, alone) = send(
        &router,
        Method::POST,
        "/api/admin/health/network",
        &headers,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{alone}");
    assert_eq!(alone["page"]["address"]["checkedAt"], again["checkedAt"]);
    Ok(())
}

/// The Delivery page reads what every sender counted (#14868, the Node
/// release's `getDeliveryAnswer`): each channel's last hour and last day,
/// why messages failed with what each code means and its provider's page, how
/// many projects a failure reached, every on-call page together and the policy
/// runs that never started - in the keys `NotificationDeliveryAnswer` has. The
/// support bundle keeps the same under `notificationDelivery`, and each of the
/// last 24 hours. Keys of this
/// test's own in the Valkey every test shares, taken out after.
#[tokio::test]
async fn the_delivery_page_reads_what_every_sender_counted() -> TestResult {
    use ou_admin::delivery_ledger::{
        DeliveryChannel, DeliveryConfig, DeliveryLedger, DeliveryOutcome, LedgerKey, LedgerRecord,
        NOTIFICATION_DELIVERY_CHANNELS,
    };

    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let prefix = format!("ou-admin-test:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
    let now = Utc::now();
    let record =
        |channel, config, is_on_call_page, outcome, reason: &str, project: Option<Uuid>| {
            LedgerRecord {
                key: LedgerKey {
                    channel,
                    config,
                    is_on_call_page,
                    outcome,
                    reason: reason.to_string(),
                },
                project_id: project.map(|id| id.to_string()),
                at: Some(now),
            }
        };
    let project = Uuid::new_v4();
    for written in [
        record(
            DeliveryChannel::Sms,
            DeliveryConfig::Server,
            true,
            DeliveryOutcome::Sent,
            "",
            None,
        ),
        record(
            DeliveryChannel::Sms,
            DeliveryConfig::Server,
            true,
            DeliveryOutcome::Sent,
            "",
            None,
        ),
        record(
            DeliveryChannel::Sms,
            DeliveryConfig::Server,
            true,
            DeliveryOutcome::Sent,
            "",
            None,
        ),
        record(
            DeliveryChannel::Sms,
            DeliveryConfig::Server,
            true,
            DeliveryOutcome::Undelivered,
            "twilio:30003",
            Some(project),
        ),
        record(
            DeliveryChannel::Email,
            DeliveryConfig::Project,
            false,
            DeliveryOutcome::Failed,
            "smtp:535",
            Some(project),
        ),
        record(
            DeliveryChannel::Email,
            DeliveryConfig::Server,
            false,
            DeliveryOutcome::NotSent,
            "",
            None,
        ),
        record(
            DeliveryChannel::OnCallPolicy,
            DeliveryConfig::Server,
            true,
            DeliveryOutcome::NotStarted,
            "",
            Some(project),
        ),
    ] {
        ledger.write(&written).await?;
    }
    let master_id = seed_master_admin(&pool).await?;
    let auth = Arc::new(InMemoryAuthResolver::new("delivery-jwt-secret"));
    let master_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        session_id: Some("sess-delivery".to_string()),
        is_master_admin: true,
        exp: Some((Utc::now() + ChronoDuration::hours(1)).timestamp()),
    })?;
    let auth_hdr = format!("Bearer {master_jwt}");
    let router = build_admin_router(
        base_admin_state(pool.clone())
            .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
            .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
            .with_delivery_ledger_prefix(prefix.clone()),
    );
    let headers = [("authorization", auth_hdr.as_str())];
    let (st, _, answer) = send(
        &router,
        Method::GET,
        "/api/admin/health/delivery",
        &headers,
        None,
    )
    .await?;
    let (bundle_status, _, bundle) = send(
        &router,
        Method::GET,
        "/api/admin/health/support-bundle",
        &headers,
        None,
    )
    .await?;
    // Every key this test wrote, taken out of the Valkey the tests share.
    let hour_ms = now.timestamp_millis().div_euclid(3_600_000) * 3_600_000;
    for hour in [hour_ms - 3_600_000, hour_ms] {
        valkey.delete(&ledger.minutes_key(hour)).await?;
        valkey.delete(&ledger.hours_key(hour)).await?;
    }
    for channel in NOTIFICATION_DELIVERY_CHANNELS {
        for config in DeliveryConfig::ALL {
            valkey
                .delete(&ledger.failed_projects_key(channel, config))
                .await?;
        }
    }

    assert_eq!(st, StatusCode::OK, "{answer}");
    assert_eq!(answer["isChecked"], true, "{answer}");
    let channels = answer["channels"].as_array().ok_or("channels")?;
    assert_eq!(channels.len(), 12);
    let sms = &channels[1];
    assert_eq!(sms["channel"], "sms");
    assert_eq!(
        sms["lastDay"]["counts"],
        json!({"sent": 3, "failed": 0, "notSent": 0, "delivered": 0, "undelivered": 1, "answered": 0, "notAnswered": 0})
    );
    // Of the three handed to Twilio, one never arrived.
    let success = sms["lastHour"]["successPercent"]
        .as_f64()
        .ok_or("successPercent")?;
    assert!((success - 200.0 / 3.0).abs() < 1e-9, "{success}");
    assert_eq!(
        sms["projectsAffected"]["lastDay"],
        json!({"server": 1, "project": 0})
    );
    let email = &channels[0];
    assert_eq!(email["lastDay"]["counts"]["failed"], 1);
    assert_eq!(email["lastDay"]["counts"]["notSent"], 1);
    assert_eq!(
        email["projectsAffected"]["lastDay"],
        json!({"server": 0, "project": 1})
    );
    let reasons = answer["reasons"].as_array().ok_or("reasons")?;
    assert_eq!(reasons.len(), 2, "{answer}");
    let twilio = reasons
        .iter()
        .find(|reason| reason["reason"] == "twilio:30003")
        .ok_or("twilio")?;
    assert_eq!(twilio["channel"], "sms");
    assert_eq!(twilio["config"], "server");
    assert_eq!(twilio["label"], "Twilio 30003");
    assert_eq!(twilio["meaning"], "The phone is off or out of reach.");
    assert_eq!(
        twilio["url"],
        "https://www.twilio.com/docs/api/errors/30003"
    );
    assert_eq!(twilio["lastHour"], 1);
    let smtp = reasons
        .iter()
        .find(|reason| reason["reason"] == "smtp:535")
        .ok_or("smtp")?;
    assert_eq!(smtp["config"], "project");
    assert_eq!(smtp["url"], "/docs/emails/smtp#troubleshooting");
    assert_eq!(answer["onCallPages"]["lastHour"]["counts"]["sent"], 3);
    assert_eq!(
        answer["onCallPages"]["lastHour"]["counts"]["undelivered"],
        1
    );
    assert_eq!(
        answer["policyRunsNotStarted"],
        json!({"lastHour": 1, "lastDay": 1})
    );
    assert_eq!(
        answer["emailReputation"],
        json!({"sent": 0, "bounced": 0, "complained": 0})
    );

    assert_eq!(bundle_status, StatusCode::OK);
    let delivery = &bundle["notificationDelivery"];
    assert_eq!(delivery["isChecked"], true, "{delivery}");
    assert_eq!(delivery["channels"], answer["channels"]);
    let hours = delivery["hours"].as_array().ok_or("hours")?;
    assert_eq!(hours.len(), 24);
    let this_hour = hours.last().ok_or("this hour")?;
    assert_eq!(
        this_hour["counts"].as_array().map(Vec::len),
        Some(5),
        "{this_hour}"
    );
    Ok(())
}

/// Without Valkey, nothing is said of delivery: the page says the counts could
/// not be read, never that nothing was sent (`getUncheckedAnswer`).
#[tokio::test]
async fn without_valkey_the_delivery_page_is_not_checked() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let master_id = seed_master_admin(&pool).await?;
    let auth = Arc::new(InMemoryAuthResolver::new("delivery-unchecked-secret"));
    let master_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        session_id: Some("sess-delivery-unchecked".to_string()),
        is_master_admin: true,
        exp: Some((Utc::now() + ChronoDuration::hours(1)).timestamp()),
    })?;
    let auth_hdr = format!("Bearer {master_jwt}");
    let router = build_admin_router(
        base_admin_state(pool.clone())
            .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>),
    );
    let (st, _, answer) = send(
        &router,
        Method::GET,
        "/api/admin/health/delivery",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(answer["isChecked"], false);
    assert_eq!(answer["channels"], json!([]));
    assert_eq!(
        answer["onCallPages"]["lastDay"]["successPercent"],
        Value::Null
    );
    Ok(())
}

/// The bundle's top-level keys as OneUptime Health > Support Bundle lists
/// them before it is downloaded (`SUPPORT_BUNDLE_CONTENTS`), each line's.
fn support_bundle_page_keys() -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let page = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../../../packages/App/FeatureSet/AdminDashboard/src/Pages/Health/SupportBundleContents.ts",
    );
    let source = std::fs::read_to_string(page)?;
    let (_, mut rest) = source
        .split_once("export const SUPPORT_BUNDLE_CONTENTS")
        .ok_or("the page lists no SUPPORT_BUNDLE_CONTENTS")?;
    let mut keys = Vec::new();
    while let Some(at) = rest.find("keys:") {
        rest = rest[at + "keys:".len()..].trim_start();
        let inner = rest.strip_prefix('[').ok_or("keys: that are not a list")?;
        let end = inner.find(']').ok_or("an unclosed list of keys")?;
        keys.extend(
            inner[..end]
                .split('"')
                .skip(1)
                .step_by(2)
                .map(str::to_string),
        );
        rest = &inner[end..];
    }
    Ok(keys)
}

/// OneUptime Health > Support Bundle lists what the bundle holds before it
/// is downloaded (#12796, #15730): each section of the bundle is on that
/// list, once, so nothing leaves the install unnamed, and the list names
/// nothing the bundle does not hold - on the Community Edition and the
/// Enterprise Edition alike, as Node's test held it. Each holds what Node's
/// did, redacted as Node redacted it; a section this server does not fill
/// yet says so and names its issue.
#[tokio::test]
async fn the_support_bundle_holds_each_section_its_page_lists_once() -> TestResult {
    use ou_admin::enterprise_license::{
        EnterpriseLicenseFacts, EnterpriseLicenseFeaturesFacts, LicenseSource,
    };
    use ou_admin::support_bundle::{not_collected_yet, NOT_COLLECTED_SECTIONS};

    #[derive(Debug)]
    struct Enterprise;

    impl EnterpriseFeatures for Enterprise {
        fn is_feature_active(&self, feature: &str) -> bool {
            feature == "instance-health"
        }

        fn is_enterprise_edition(&self) -> bool {
            true
        }
    }

    #[derive(Debug)]
    struct Valid;

    #[async_trait::async_trait]
    impl LicenseSource for Valid {
        async fn license(&self) -> Option<EnterpriseLicenseFacts> {
            Some(EnterpriseLicenseFacts {
                status: "valid".to_string(),
                verification: Some("verified".to_string()),
                grace_reason: None,
                expires_at: chrono::DateTime::parse_from_rfc3339("2027-06-30T00:00:00Z")
                    .ok()
                    .map(|at| at.with_timezone(&Utc)),
                grace_ends_at: None,
                is_evaluation: Some(false),
                user_limit: Some(50),
                features: Some(EnterpriseLicenseFeaturesFacts::All),
            })
        }
    }

    assert!(
        NOT_COLLECTED_SECTIONS.is_empty(),
        "every support bundle section must be collected: {NOT_COLLECTED_SECTIONS:?}"
    );

    let listed = support_bundle_page_keys()?;
    let mut sorted = listed.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), listed.len(), "a key listed twice: {listed:?}");
    assert_eq!(listed.len(), 38, "{listed:?}");

    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    // What only the bundle's redaction keeps in: a password in an instance
    // health log's message, a token in its metadata, the settings' secrets,
    // and text in a kind of the Admin Dashboard's settings.
    sqlx::query(
        r#"INSERT INTO "InstanceHealthLog"
             ("version", "eventType", "status", "message", "metadata", "thresholdPercent", "capacityBeforePercent")
           VALUES (1, 'clickhouse-pruning', 'success', $1, $2, 80, 91.5)"#,
    )
    .bind("Pruned through postgres://oneuptime:hunter2-in-a-log@db:5432/oneuptime")
    .bind(json!({ "token": "metadata-token-must-not-leak", "freedParts": 12 }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "disableSignup" = TRUE, "emailServerType" = 'Custom SMTP',
               "smtpAuthType" = 'smtp-kind-must-not-leak', "sessionLengthInMinutes" = 43200
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;

    let master_api_key = Uuid::new_v4();
    let auth = Arc::new(InMemoryAuthResolver::new("support-bundle-jwt-secret"));
    auth.set_master_api_key(master_api_key, Some(Uuid::new_v4().to_string()));
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_SECRET", "cluster-key-must-not-leak"),
        ("DATABASE_PASSWORD", "database-password-must-not-leak"),
        ("DATABASE_HOST", "postgres"),
        ("DATABASE_PORT", "54xx"),
        ("HOST", "admin.example.test"),
        ("GIT_SHA", "0123abcd"),
    ]);
    let community = base_admin_state(pool.clone())
        .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
        .with_config_snapshot(AdminConfigSnapshot::from_env(&env))
        .with_health_settings(ou_admin::HealthSettings::from_env(&env, false))
        .with_pg_installation_health(HealthThresholds::default());
    let enterprise = community
        .clone()
        .with_enterprise_features(Arc::new(Enterprise))
        .with_license_source(Arc::new(Valid));
    let headers = [("apikey", master_api_key.to_string())];
    let headers: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();

    for (edition, state) in [("Community", community), ("Enterprise", enterprise)] {
        let router = build_admin_router(state);
        let (status, raw, bundle) = send(
            &router,
            Method::GET,
            "/api/admin/health/support-bundle",
            &headers,
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{raw}");

        let mut keys: Vec<String> = bundle
            .as_object()
            .ok_or("the bundle is no object")?
            .keys()
            .cloned()
            .collect();
        keys.sort();
        assert_eq!(
            keys, sorted,
            "{edition}: the bundle's sections are not the page's"
        );

        // Zero sections remain uncollected.
        for key in &keys {
            assert_ne!(
                bundle[key.as_str()],
                not_collected_yet(),
                "{edition}: section {key} is still not collected!"
            );
        }

        // Nothing the redaction keeps in leaves the server.
        for secret in [
            "cluster-key-must-not-leak",
            "database-password-must-not-leak",
            "hunter2-in-a-log",
            "metadata-token-must-not-leak",
            "smtp-kind-must-not-leak",
        ] {
            assert!(!raw.contains(secret), "{edition}: {secret} left the server");
        }

        // The release, the build and the edition this process runs.
        assert_eq!(bundle["instance"]["edition"], edition);
        assert_eq!(bundle["instance"]["gitSha"], "0123abcd");
        assert_eq!(bundle["instance"]["host"], "admin.example.test");
        assert_eq!(bundle["instance"]["nodeVersion"], Value::Null);
        if edition == "Enterprise" {
            assert_eq!(bundle["instance"]["license"]["status"], "valid");
            assert_eq!(bundle["instance"]["license"]["verification"], "verified");
            assert_eq!(bundle["instance"]["license"]["graceReason"], Value::Null);
            assert_eq!(
                bundle["instance"]["license"]["expiresAt"],
                "2027-06-30T00:00:00.000Z"
            );
            assert_eq!(bundle["instance"]["license"]["isEvaluation"], false);
            assert_eq!(bundle["instance"]["license"]["userLimit"], 50);
            assert_eq!(bundle["instance"]["license"]["features"], "all");
            assert_eq!(
                bundle["instance"]["license"]["instanceHealthAvailable"],
                true
            );
        } else {
            assert_eq!(bundle["instance"]["license"], Value::Null);
        }
        assert!(bundle["runtime"]["cpuCount"].as_u64().unwrap_or(0) >= 1);
        assert!(bundle["runtime"]["processMemory"]["rssBytes"].is_u64());

        // Only allow-listed settings with their values; a secret only as set.
        assert_eq!(bundle["config"]["DATABASE_HOST"], "postgres");
        assert_eq!(bundle["config"]["GIT_SHA"], "0123abcd");
        assert_eq!(bundle["config"].get("ONEUPTIME_SECRET"), None);
        let setting = |name: &str| {
            bundle["settings"]
                .as_array()
                .and_then(|settings| settings.iter().find(|entry| entry["name"] == name))
                .cloned()
                .unwrap_or(Value::Null)
        };
        assert_eq!(
            setting("ONEUPTIME_SECRET"),
            json!({ "name": "ONEUPTIME_SECRET", "secret": "set", "source": "environment" })
        );
        assert_eq!(
            setting("DATABASE_HOST"),
            json!({ "name": "DATABASE_HOST", "value": "postgres", "source": "environment" })
        );
        assert!(setting("DATABASE_PORT")["invalid"].is_string());
        let warnings = bundle["configWarnings"]
            .as_array()
            .ok_or("no configWarnings")?;
        assert!(warnings
            .iter()
            .any(|warning| warning["envVar"] == "DATABASE_PORT"
                && warning["rawValue"] == "54xx"
                && warning["fallbackValue"] == 5432));

        // The Admin Dashboard's settings as switches, kinds and numbers.
        assert_eq!(
            bundle["adminDashboardSettings"]["switches"]["disableSignup"],
            true
        );
        assert_eq!(
            bundle["adminDashboardSettings"]["kinds"]["emailServerType"],
            "Custom SMTP"
        );
        assert_eq!(
            bundle["adminDashboardSettings"]["kinds"]["smtpAuthType"],
            "unrecognized"
        );
        assert_eq!(
            bundle["adminDashboardSettings"]["numbers"]["sessionLengthInMinutes"],
            43200
        );

        // The doctor's checks, which the command-line bundles write as doctor.json.
        assert!(bundle["doctor"]["findings"].is_array());
        assert_eq!(bundle["doctor"]["addressProof"], Value::Null);
        assert!(bundle["capacity"]["results"].is_array());
        // The last 30 days, counted in UTC.
        assert!(bundle["doctorHistory"]["days"].is_array());
        assert_eq!(bundle["doctorHistory"]["timezone"], "UTC");
        assert!(bundle["networkAndDomains"].is_object());
        assert_eq!(bundle["network"], Value::Null);
        assert!(bundle["notificationDelivery"]["hours"].is_array());
        assert_eq!(bundle["visitorAddresses"]["checked"], true);
        assert_eq!(bundle["receivingHistory"]["days"], 30);

        // No proxy and no certificate authority of your own are set here.
        assert_eq!(bundle["outboundProxy"]["isSet"], false);
        assert_eq!(
            bundle["trustedCaCertificates"],
            json!({
                "isSet": false,
                "file": null,
                "certificates": [],
                "unreadableBlocks": 0,
                "problem": null,
                "reason": null,
            })
        );
        // Without Valkey, Twilio's refusals and the probes' are not known;
        // the SMS and calls waiting for theirs are read from PostgreSQL.
        assert_eq!(bundle["twilioCallbacks"]["kinds"], Value::Null);
        assert_eq!(
            bundle["twilioCallbacks"]["unanswered"]["sms"], 0,
            "{}",
            bundle["twilioCallbacks"]
        );
        assert_eq!(bundle["twilioCallbacks"]["isOnCallCallsInUse"], false);
        assert_eq!(bundle["probeWorkRefusals"], Value::Null);

        // The month of the instance health log, scrubbed, naming where the rest is.
        let history = &bundle["history"];
        assert_eq!(history["windowDays"], 30);
        assert_eq!(history["maxEntries"], 500);
        assert_eq!(
            history["note"],
            ou_admin::support_bundle::HISTORY_ELSEWHERE_NOTE
        );
        assert_eq!(history["instanceHealthLog"]["isTruncated"], false);
        assert_eq!(history["instanceHealthLog"]["error"], Value::Null);
        let entry = &history["instanceHealthLog"]["entries"][0];
        assert_eq!(entry["eventType"], "clickhouse-pruning");
        assert_eq!(entry["thresholdPercent"], 80);
        assert_eq!(entry["capacityBeforePercent"], 91.5);
        assert_eq!(entry["metadata"]["freedParts"], 12);
        assert!(entry["message"]
            .as_str()
            .is_some_and(|message| message.starts_with("Pruned through postgres://oneuptime:")));
    }
    Ok(())
}

/// Live PostgreSQL + ClickHouse + Valkey end-to-end verification of all 13
/// newly collected support bundle sections (#15899), credential scrubbing,
/// and gzip / `Cache-Control: no-store` / `Vary: Accept-Encoding` responses.
#[tokio::test]
async fn the_support_bundle_collects_all_13_sections_redacts_secrets_and_gzips() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    let Some(clickhouse) = connect_clickhouse()? else {
        return Ok(());
    };

    let now = Utc::now();
    let probe_id = Uuid::new_v4();
    let probe_name = format!("Global Probe {}", probe_id.simple());
    let late_since = now - ChronoDuration::minutes(5);
    let last_late_at = now - ChronoDuration::seconds(30);
    let last_late_due = now - ChronoDuration::minutes(3);

    // 1. Seed a connected global probe that is behind on monitorChecks + Valkey diagnostics.
    let probe_slug = format!("global-probe-{}", probe_id.simple());
    sqlx::query(
        r#"INSERT INTO "Probe"
             ("_id", "version", "name", "slug", "key", "probeVersion", "isGlobalProbe", "connectionStatus", "lastAlive",
              "checksLateSince", "checksLastLateAt", "checksLastLateDueAt")
           VALUES ($1, 1, $2, $3, 'probe-key-internal', '18.8.0', TRUE, 'connected', $4, $5, $6, $7)"#,
    )
    .bind(probe_id)
    .bind(&probe_name)
    .bind(&probe_slug)
    .bind(now)
    .bind(late_since)
    .bind(last_late_at)
    .bind(last_late_due)
    .execute(&pool)
    .await?;

    let probe_diag_key = format!("probe-replica-diagnostics:{probe_id}");
    let replica_payload = json!({
        "instanceId": "probe-copy-1",
        "hostname": "probe-2-pod",
        "reportedVersion": "18.8.0",
        "reportedAt": now.to_rfc3339(),
        "receivedAt": now.to_rfc3339(),
        "clockSkewMs": 120,
        "uptimeSeconds": 900,
        "monitoringWorkers": 20,
        "monitorFetchLimit": 5,
        "invertedBatching": true,
        "configEnvPrefix": "GLOBAL_PROBE_2",
        "monitorSlotsUsed": 10,
        "monitorSlotsTotal": 50,
        "syntheticSlotsUsed": 1,
        "syntheticSlotsTotal": 4,
        "syntheticWaiterCount": 0,
        "syntheticRejectedCount": 0,
        "devicePollSlotsUsed": 0,
        "devicePollSlotsTotal": 10,
        "devicePollSaturated": false,
        "monitorBatcherQueueSize": 2,
        "monitorBatcherDroppedCount": 0,
        "deviceBatcherQueueSize": 0,
        "deviceBatcherDroppedCount": 0,
        "eventLoopMaxDriftMs": 2500,
        "rssBytes": 123456789,
        "heapUsedBytes": 65432100,
        "icmpCapable": true,
        "icmpError": null,
        "icmpFallbackActive": false,
        "playwrightReady": true,
        "playwrightError": null,
        "devShmFreeBytes": 536870912,
    });
    valkey
        .hash_set_with_expiry(
            &probe_diag_key,
            "probe-copy-1",
            &replica_payload.to_string(),
            Duration::from_secs(60),
        )
        .await?;

    // 2. Seed a dead-letter job on "Worker" with secrets in payload, error, stack, logs, options.
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    sqlx::query(
        r#"INSERT INTO "ou_job_dead_letters"
             ("original_job_id", "queue", "payload", "attempts", "last_error", "failed_at",
              "created_at", "processed_at", "processed_by", "stack_trace", "logs", "options")
           VALUES ($1, 'Worker', $2, 3, $3, $4, $5, $6, 'worker-host-1', $7, $8, $9)"#,
    )
    .bind(777_i64)
    .bind(json!({
        "jobName": "Webhook:Deliver",
        "data": { "target": "https://hooks.example.test", "apiKey": "dlq-apikey-must-not-leak" }
    }))
    .bind("Job timeout of 30000ms exceeded (password=dlq-err-pass-must-not-leak)")
    .bind(now)
    .bind(now - ChronoDuration::seconds(35))
    .bind(now - ChronoDuration::seconds(30))
    .bind(json!([
        "Error: connect postgres://u:dlq-stack-pass-must-not-leak@pg:5432/db"
    ]))
    .bind(json!([
        "[+0ms] Started \"Webhook:Deliver\".",
        "[+100ms] Posting webhook with token=dlq-log-token-must-not-leak"
    ]))
    .bind(json!({
        "timeout": 30000,
        "secret": "dlq-opt-secret-must-not-leak"
    }))
    .execute(&pool)
    .await?;

    // 3. Seed ACME certificates (healthy primary host, expired custom domain, expiring soon)
    //    and a Valkey order failure with a secret in the error message.
    let expired_domain = format!("expired-{}.example.test", Uuid::new_v4().simple());
    let expiring_domain = format!("expiring-{}.example.test", Uuid::new_v4().simple());
    for (domain, issued, expires) in [
        (
            "admin.example.test",
            now - ChronoDuration::days(10),
            now + ChronoDuration::days(80),
        ),
        (
            expired_domain.as_str(),
            now - ChronoDuration::days(100),
            now - ChronoDuration::days(5),
        ),
        (
            expiring_domain.as_str(),
            now - ChronoDuration::days(85),
            now + ChronoDuration::days(5),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "AcmeCertificate"
                 ("_id", "version", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt")
               VALUES ($1, 1, $2, 'cert-placeholder', 'key-placeholder', $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(domain)
        .bind(issued)
        .bind(expires)
        .execute(&pool)
        .await?;
    }
    let tls_failure_key = format!("CustomDomainCertificateOrderFailure-{expired_domain}");
    valkey
        .set(
            &tls_failure_key,
            json!({
                "error": "ACME failed with token=tls-err-secret-must-not-leak",
                "cause": "caa",
                "failedAt": now.to_rfc3339(),
                "failures": 4
            })
            .to_string(),
            Duration::from_secs(60),
        )
        .await?;

    let master_api_key = Uuid::new_v4();
    let auth = Arc::new(InMemoryAuthResolver::new("support-bundle-live-jwt"));
    auth.set_master_api_key(master_api_key, Some(Uuid::new_v4().to_string()));
    let env = EnvSource::from_pairs([
        ("HOST", "admin.example.test"),
        ("HTTP_PROTOCOL", "https"),
        ("PROVISION_SSL", "true"),
        ("CLICKHOUSE_DATABASE", "default"),
    ]);
    let state = base_admin_state(pool.clone())
        .with_auth_resolver(auth)
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
        .with_clickhouse(Arc::clone(&clickhouse))
        .with_config_snapshot(AdminConfigSnapshot::from_env(&env))
        .with_health_settings(ou_admin::HealthSettings::from_env(&env, false))
        .with_pg_installation_health(HealthThresholds::default());
    let router = build_admin_router(state);

    // 4. Request gzipped support bundle (GET + Accept-Encoding: gzip).
    let gzip_req = Request::builder()
        .method(Method::GET)
        .uri("/api/admin/health/support-bundle")
        .header("apikey", master_api_key.to_string())
        .header(header::ACCEPT_ENCODING, "deflate, gzip")
        .body(Body::empty())?;
    let gzip_resp = router.clone().oneshot(gzip_req).await?;
    assert_eq!(gzip_resp.status(), StatusCode::OK);
    assert_eq!(
        gzip_resp.headers().get(header::CONTENT_ENCODING),
        Some(&axum::http::HeaderValue::from_static("gzip"))
    );
    assert_eq!(
        gzip_resp.headers().get(header::CACHE_CONTROL),
        Some(&axum::http::HeaderValue::from_static("no-store"))
    );
    assert_eq!(
        gzip_resp.headers().get(header::VARY),
        Some(&axum::http::HeaderValue::from_static("Accept-Encoding"))
    );
    let gz_bytes = gzip_resp.into_body().collect().await?.to_bytes();
    let mut decoder = GzDecoder::new(gz_bytes.as_ref());
    let mut raw_json = String::new();
    decoder.read_to_string(&mut raw_json)?;
    let bundle: Value = serde_json::from_str(&raw_json)?;

    // Also verify Accept-Encoding: gzip;q=0 serves plain uncompressed JSON with Vary + no-store.
    let plain_req = Request::builder()
        .method(Method::POST)
        .uri("/api/admin/health/support-bundle")
        .header("clusterkey", "test-cluster-key")
        .header(header::ACCEPT_ENCODING, "gzip;q=0")
        .body(Body::empty())?;
    let plain_resp = router.clone().oneshot(plain_req).await?;
    assert_eq!(plain_resp.status(), StatusCode::OK);
    assert!(plain_resp.headers().get(header::CONTENT_ENCODING).is_none());
    assert_eq!(
        plain_resp.headers().get(header::CACHE_CONTROL),
        Some(&axum::http::HeaderValue::from_static("no-store"))
    );
    assert_eq!(
        plain_resp.headers().get(header::VARY),
        Some(&axum::http::HeaderValue::from_static("Accept-Encoding"))
    );
    let plain_bytes = plain_resp.into_body().collect().await?.to_bytes();
    let plain_bundle: Value = serde_json::from_slice(&plain_bytes)?;
    assert_eq!(plain_bundle["postgres"]["connected"], true);

    // Cleanup Valkey keys before asserting so shared test Valkey stays spotless even on failure.
    let _ = valkey.delete(&probe_diag_key).await;
    let _ = valkey.delete(&tls_failure_key).await;

    // 5. Verify zero secret leakage across the entire bundle.
    for secret in [
        "dlq-apikey-must-not-leak",
        "dlq-err-pass-must-not-leak",
        "dlq-stack-pass-must-not-leak",
        "dlq-log-token-must-not-leak",
        "dlq-opt-secret-must-not-leak",
        "tls-err-secret-must-not-leak",
    ] {
        assert!(!raw_json.contains(secret), "secret leaked: {secret}");
    }

    // 6. Verify every single one of the 13 sections!
    // (1) postgres schema
    assert_eq!(bundle["postgres"]["connected"], true);
    assert!(bundle["postgres"]["serverVersion"].is_string());
    assert!(
        bundle["postgres"]["databaseSizeInBytes"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
    assert!(bundle["postgres"]["tableCount"].as_u64().unwrap_or(0) > 0);
    assert!(bundle["postgres"]["tables"].is_array());

    // (2) clickhouse schema
    assert_eq!(bundle["clickhouse"]["connected"], true);
    assert_eq!(bundle["clickhouse"]["database"], "default");
    assert!(bundle["clickhouse"]["serverVersion"].is_string());
    assert!(bundle["clickhouse"]["tables"].is_array());

    // (3) components
    assert_eq!(bundle["components"]["postgres"]["connected"], true);
    assert!(
        bundle["components"]["postgres"]["databaseSizeInBytes"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
    assert_eq!(bundle["components"]["clickhouse"]["connected"], true);
    assert!(bundle["components"]["clickhouse"]["diskByNode"].is_array());
    assert_eq!(bundle["components"]["redis"]["connected"], true);
    assert!(bundle["components"]["redis"]["usedMemoryInBytes"].is_number());
    assert!(bundle["components"]["redis"]["maxMemoryPolicy"].is_string());
    let queues = bundle["components"]["queues"]
        .as_array()
        .ok_or("components.queues missing")?;
    assert_eq!(queues.len(), 13);
    let worker_q = queues
        .iter()
        .find(|q| q["name"] == "Worker")
        .ok_or("Worker queue missing")?;
    assert_eq!(worker_q["error"], false);
    assert_eq!(worker_q["failed"], 1);

    // (4) queueDiagnostics
    let q_diag = bundle["queueDiagnostics"]
        .as_array()
        .ok_or("queueDiagnostics missing")?;
    assert_eq!(q_diag.len(), 13);
    let worker_diag = q_diag
        .iter()
        .find(|q| q["name"] == "Worker")
        .ok_or("Worker queueDiagnostics missing")?;
    assert_eq!(worker_diag["error"], false);
    assert_eq!(worker_diag["recentFailedJobsReturned"], 1);
    let failed_job = &worker_diag["recentFailedJobs"][0];
    assert_eq!(failed_job["id"], "777");
    assert_eq!(failed_job["name"], "Webhook:Deliver");
    assert_eq!(failed_job["failureCategory"], "timeout");
    assert_eq!(failed_job["processedBy"], "worker-host-1");

    // (5) logs
    assert_eq!(bundle["logs"]["application"]["source"], "fleet");
    assert_eq!(bundle["logs"]["application"]["keptForHours"], 24);
    assert_eq!(bundle["logs"]["application"]["query"]["limitPerRole"], 300);
    assert_eq!(bundle["logs"]["postgres"]["connected"], true);
    assert_eq!(bundle["logs"]["clickhouse"]["connected"], true);
    assert_eq!(bundle["logs"]["redis"]["connected"], true);
    assert!(bundle["logs"]["redis"]["stats"].is_object());
    assert_eq!(
        bundle["logs"]["containerLogsNote"],
        ou_admin::support_bundle_probes::CONTAINER_LOGS_NOTE
    );

    // (6) postgresDiagnostics
    assert_eq!(bundle["postgresDiagnostics"]["connected"], true);
    assert!(!bundle["postgresDiagnostics"]["settings"]
        .as_array()
        .unwrap_or(&Vec::new())
        .is_empty());
    assert!(bundle["postgresDiagnostics"]["connections"].is_object());
    assert!(bundle["postgresDiagnostics"]["topTablesBySize"].is_array());

    // (7) postgresClusterHealth
    assert_eq!(bundle["postgresClusterHealth"]["connected"], true);
    assert_eq!(bundle["postgresClusterHealth"]["role"], "primary");
    assert!(bundle["postgresClusterHealth"]["connections"].is_object());
    assert!(bundle["postgresClusterHealth"]["database"].is_object());
    assert!(bundle["postgresClusterHealth"]["wraparound"].is_object());

    // (8) postgresSessionDiagnostics
    assert!(bundle["postgresSessionDiagnostics"]["checkedAt"].is_string());
    assert!(bundle["postgresSessionDiagnostics"]["lockTimeout"].is_string());
    assert!(bundle["postgresSessionDiagnostics"]["jit"].is_string());
    assert!(bundle["postgresSessionDiagnostics"]["statementTimeout"].is_string());
    assert!(bundle["postgresSessionDiagnostics"]["startupParametersStripped"].is_boolean());
    assert_eq!(bundle["postgresSessionDiagnostics"]["error"], Value::Null);

    // (9) clickhouseDiagnostics
    assert_eq!(bundle["clickhouseDiagnostics"]["connected"], true);
    assert!(bundle["clickhouseDiagnostics"]["sessionSettings"].is_array());
    assert!(bundle["clickhouseDiagnostics"]["mutations"]["total"].is_number());
    assert!(bundle["clickhouseDiagnostics"]["activeMerges"].is_number());
    assert!(bundle["clickhouseDiagnostics"]["clusterHealth"]["tieredStorage"]["disks"].is_array());

    // (10) clickhouseTelemetryIngestion
    assert_eq!(bundle["clickhouseTelemetryIngestion"]["connected"], true);
    let signals = bundle["clickhouseTelemetryIngestion"]["tables"]
        .as_array()
        .ok_or("clickhouseTelemetryIngestion.tables missing")?;
    assert_eq!(signals.len(), 3);
    assert_eq!(signals[0]["telemetryType"], "Logs");
    assert_eq!(signals[1]["telemetryType"], "Metrics");
    assert_eq!(signals[2]["telemetryType"], "Traces");

    // (11) probeFleetDiagnostics
    assert_eq!(bundle["probeFleetDiagnostics"]["totalReplicaCount"], 1);
    assert_eq!(bundle["probeFleetDiagnostics"]["unhealthyReplicaCount"], 1);
    assert_eq!(
        bundle["probeFleetDiagnostics"]["issueCountsByKind"]["inverted_batching"],
        1
    );
    assert_eq!(
        bundle["probeFleetDiagnostics"]["issueCountsByKind"]["high_event_loop_drift"],
        1
    );

    // (12) globalProbesBehind
    let behind = bundle["globalProbesBehind"]
        .as_array()
        .ok_or("globalProbesBehind missing")?;
    let behind_probe = behind
        .iter()
        .find(|p| p["id"] == probe_id.to_string())
        .ok_or("behind probe missing")?;
    assert_eq!(behind_probe["name"], probe_name);
    assert_eq!(behind_probe["work"], "monitorChecks");
    assert!(behind_probe["behindByMs"].as_i64().unwrap_or(0) > 0);
    assert_eq!(behind_probe["configEnvPrefix"], "GLOBAL_PROBE_2");

    // (13) tlsCertificates
    assert_eq!(bundle["tlsCertificates"]["totalCertificates"], 3);
    assert_eq!(bundle["tlsCertificates"]["healthyCount"], 1);
    assert_eq!(bundle["tlsCertificates"]["expiredCount"], 1);
    assert_eq!(bundle["tlsCertificates"]["expiringSoonCount"], 1);
    assert_eq!(bundle["tlsCertificates"]["repeatedFailureCount"], 1);
    assert_eq!(
        bundle["tlsCertificates"]["primaryHostDomain"],
        "admin.example.test"
    );
    assert_eq!(
        bundle["tlsCertificates"]["primaryHostCertificate"]["status"],
        "healthy"
    );
    assert_eq!(
        bundle["tlsCertificates"]["expired"][0]["domain"],
        expired_domain
    );
    assert_eq!(
        bundle["tlsCertificates"]["expired"][0]["recentOrderFailures"],
        4
    );
    assert_eq!(
        bundle["tlsCertificates"]["expired"][0]["lastOrderCause"],
        "caa"
    );
    assert_eq!(
        bundle["tlsCertificates"]["expiringSoon"][0]["domain"],
        expiring_domain
    );

    Ok(())
}

#[tokio::test]
async fn r3_admin_health_capacity_logs_failed_jobs_self_monitoring_and_live_telemetry_parity(
) -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };
    let Some(ch) = connect_clickhouse()? else {
        return Ok(());
    };
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };

    let master_id = seed_master_admin(&pool).await?;
    let auth = Arc::new(InMemoryAuthResolver::new("r3-admin-parity-secret"));
    let exp = Some((Utc::now() + ChronoDuration::hours(1)).timestamp());
    let master_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        session_id: Some("sess-r3-admin".to_string()),
        is_master_admin: true,
        exp,
    })?;
    let auth_hdr = [("authorization", format!("Bearer {master_jwt}"))];
    let auth_ref = [("authorization", auth_hdr[0].1.as_str())];

    let encryption_secret = "r3-self-monitoring-enc-secret-32b";
    let mut settings = HealthSettings {
        is_enterprise_edition: Some(true),
        git_sha: Some("abc123def".to_string()),
        is_billing_enabled: false,
        ..HealthSettings::default()
    };
    settings.app_role = "app".to_string();

    let rl = Arc::new(InMemoryRateLimitStore::new());
    let cluster_key = Arc::new(ClusterKeyAuthorization::new(
        Some("r3-parity-cluster-key".to_string()),
        "r3-parity-signing-key",
        Arc::new(WrongClusterKeyLimit::new(rl)),
        ClientIpResolver::new(1),
    ));
    let state = AdminState::new(
        pool.clone(),
        AdminSettings {
            host: "admin.example.test".to_string(),
            encryption: EncryptionSecrets::new(encryption_secret, None),
        },
        AdminServices {
            cluster_key,
            rate_limit_store: None,
            client_ip: ClientIpResolver::new(1),
            installation_health: None,
        },
    )
    .with_process_registry_keys(ou_admin::process_registry::ProcessRegistryKeys {
        views: format!("ou-admin-test:{}:process-registry:views", Uuid::new_v4()),
        boots: format!("ou-admin-test:{}:process-registry:boots", Uuid::new_v4()),
    })
    .with_app_version("18.8.0")
    .with_health_settings(settings)
    .with_record_service(record_service(&pool, encryption_secret)?)
    .with_clickhouse(Arc::clone(&ch))
    .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
    .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>)
    .with_session_confirmation(Arc::new(Confirmations::confirming()))
    .with_pg_installation_health(HealthThresholds::default());

    let router = build_admin_router(state.clone());

    // 1. #16535: GET /api/admin/health/clickhouse-capacity returns Node/UI schema.
    let (st, _, cap) = send(
        &router,
        Method::GET,
        "/api/admin/health/clickhouse-capacity",
        &auth_ref,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "clickhouse-capacity failed: {cap}");
    assert_eq!(cap["connected"], true);
    assert!(cap["diskTotalInBytes"].as_u64().unwrap_or(0) > 0);
    assert!(cap["diskFreeInBytes"].as_u64().is_some());
    let disk_by_node = cap["diskByNode"].as_array().ok_or("diskByNode array")?;
    assert!(!disk_by_node.is_empty(), "diskByNode must not be empty");
    assert!(disk_by_node[0]["shardNum"].is_number());
    assert!(disk_by_node[0]["host"].is_string());
    assert!(disk_by_node[0]["diskName"].is_string());
    assert!(disk_by_node[0]["totalInBytes"].as_u64().unwrap_or(0) > 0);
    assert!(cap["localTableSizesByShard"].is_array());
    assert!(cap["unansweredReplicas"].is_array());

    // 2. #16536: GET /api/admin/health/logs returns 4 diagnostic surfaces + `?part=application` filtering.
    let unique_ref = format!("ref-{}", Uuid::new_v4().simple());
    let err_line = json!({
        "time": Utc::now().to_rfc3339(),
        "level": "ERROR",
        "replica": "worker-pod-r3",
        "reference": unique_ref,
        "message": format!("Failure {unique_ref} with Authorization: Bearer sk-log-leak-999"),
    })
    .to_string();
    let warn_line = json!({
        "time": Utc::now().to_rfc3339(),
        "level": "WARN",
        "replica": "worker-pod-r3",
        "reference": unique_ref,
        "message": format!("Warning {unique_ref} only"),
    })
    .to_string();
    valkey
        .stream_add_capped_with_expiry(
            "fleet-logs:worker",
            "line",
            &[err_line, warn_line],
            1000,
            Duration::from_secs(600),
        )
        .await?;

    let (st, _, full_logs) = send(
        &router,
        Method::GET,
        &format!("/api/admin/health/logs?search={unique_ref}"),
        &auth_ref,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "logs failed: {full_logs}");
    assert!(full_logs["application"].is_object());
    assert!(full_logs["clickhouse"].is_object());
    assert!(full_logs["postgres"].is_object());
    assert!(full_logs["redis"].is_object());
    assert_eq!(full_logs["clickhouse"]["connected"], true);
    assert_eq!(full_logs["redis"]["connected"], true);

    let (st, _, app_only) = send(
        &router,
        Method::GET,
        &format!(
            "/api/admin/health/logs?part=application&level=errors&role=worker&search={unique_ref}"
        ),
        &auth_ref,
        None,
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "logs part=application failed: {app_only}"
    );
    assert!(app_only.get("clickhouse").is_none());
    let app_entries = app_only["application"]["entries"]
        .as_array()
        .ok_or("application entries")?;
    assert_eq!(app_entries.len(), 1);
    assert_eq!(app_entries[0]["level"], "ERROR");
    let msg = app_entries[0]["message"].as_str().unwrap_or("");
    assert!(msg.contains(&unique_ref));
    assert!(
        !msg.contains("sk-log-leak-999"),
        "log message must scrub secrets: {msg}"
    );

    // 3. #16537 + #16540: failed-jobs per-job filter, Node response schema, secret scrubbing, keptFailed, sorting, audit.
    let queue = PgJobQueue::new(pool.clone());
    queue.ensure_schema().await?;
    let job_a_id = Uuid::new_v4();
    let job_b_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error", "failed_at")
        VALUES
            (201, 'Worker', jsonb_build_object('jobName', 'JobA:' || $1::text), 3, E'Auth failed Authorization: Bearer sk-dlq-secret-111\nstack line 2', NOW() - INTERVAL '2 minutes'),
            (202, 'Worker', jsonb_build_object('jobName', 'JobB:' || $2::text), 3, 'Timeout password=supersecretpass', NOW() - INTERVAL '3 minutes'),
            (203, 'Workflow', '{"jobName":"WfJob"}'::jsonb, 3, 'Old failure', NOW() - INTERVAL '25 minutes'),
            (204, 'Workflow', '{"jobName":"WfJob"}'::jsonb, 3, 'Old failure', NOW() - INTERVAL '30 minutes'),
            (205, 'Workflow', '{"jobName":"WfJob"}'::jsonb, 3, 'Old failure', NOW() - INTERVAL '35 minutes')
        "#,
    )
    .bind(job_a_id)
    .bind(job_b_id)
    .execute(&pool)
    .await?;

    let (st, _, qf) = send(
        &router,
        Method::GET,
        "/api/admin/health/queue-failures",
        &auth_ref,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let q_list = qf["queues"].as_array().ok_or("queues array")?;
    assert_eq!(q_list.len(), 2);
    // Sorted by failed DESC: Workflow (3) before Worker (2), and `keptFailed` present.
    assert_eq!(q_list[0]["queueName"], "Workflow");
    assert_eq!(q_list[0]["failed"], 3);
    assert_eq!(q_list[0]["keptFailed"], 3);
    assert_eq!(q_list[1]["queueName"], "Worker");
    assert_eq!(q_list[1]["failed"], 2);
    assert_eq!(q_list[1]["keptFailed"], 2);
    let qf_text = serde_json::to_string(&qf)?;
    assert!(!qf_text.contains("sk-dlq-secret-111"));
    assert!(!qf_text.contains("supersecretpass"));

    let (st, _, jf) = send(
        &router,
        Method::GET,
        "/api/admin/health/job-failures",
        &auth_ref,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let j_list = jf["jobs"].as_array().ok_or("jobs array")?;
    // Worker jobs failed within 15 minutes so they sort ahead of Workflow's 25-35m old failures.
    assert_eq!(j_list[0]["queue"], "Worker");
    assert_eq!(j_list[0]["lastFifteenMinutes"], 1);
    assert_eq!(j_list[0]["kept"], 1);
    assert_eq!(j_list[2]["queue"], "Workflow");
    assert_eq!(j_list[2]["lastFifteenMinutes"], 0);
    assert_eq!(j_list[2]["lastHour"], 3);
    assert_eq!(j_list[2]["kept"], 3);
    let jf_text = serde_json::to_string(&jf)?;
    assert!(!jf_text.contains("sk-dlq-secret-111"));
    assert!(!jf_text.contains("supersecretpass"));

    // Unknown queue -> 400 BadData.
    let (st, _, _) = send(
        &router,
        Method::POST,
        "/api/admin/health/queues/NotARealQueue/failed-jobs/discard",
        &auth_ref,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Discard ONLY `JobA:<id>` on Worker -> leaves `JobB:<id>` intact!
    let (st, _, disc) = send(
        &router,
        Method::POST,
        "/api/admin/health/queues/Worker/failed-jobs/discard",
        &auth_ref,
        Some(json!({ "job": "JobA:<id>" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "discard JobA failed: {disc}");
    assert_eq!(
        disc,
        json!({ "queue": "Worker", "job": "JobA:<id>", "action": "discard", "count": 1 })
    );
    let remaining_worker: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_job_dead_letters" WHERE "queue" = 'Worker'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        remaining_worker, 1,
        "JobB must remain intact after discarding JobA"
    );

    // Retry ONLY `JobB:<id>` on Worker -> requeues into ou_jobs and writes FailedJobsRetried audit log.
    let (st, _, ret) = send(
        &router,
        Method::POST,
        "/api/admin/health/queues/Worker/failed-jobs/retry",
        &auth_ref,
        Some(json!({ "job": "JobB:<id>" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "retry JobB failed: {ret}");
    assert_eq!(
        ret,
        json!({ "queue": "Worker", "job": "JobB:<id>", "action": "retry", "count": 1 })
    );
    let audit_events: Vec<String> = sqlx::query_scalar(
        r#"SELECT "eventType" FROM "InstanceHealthLog" WHERE "eventType" IN ('FailedJobsDiscarded', 'FailedJobsRetried') ORDER BY "createdAt" ASC"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        audit_events,
        vec!["FailedJobsDiscarded", "FailedJobsRetried"]
    );

    // 4. #16540: ClickHouse mutations settings + live Valkey probe-replicas, fleet, versions.
    let (st, _, muts) = send(
        &router,
        Method::GET,
        "/api/admin/health/clickhouse-mutations",
        &auth_ref,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(muts["checked"], true);
    let ch_settings = muts["settings"].as_array().ok_or("ch settings")?;
    let setting_names: Vec<&str> = ch_settings
        .iter()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert!(
        setting_names.contains(&"max_concurrent_queries")
            || setting_names.contains(&"background_pool_size"),
        "expected CLICKHOUSE_INSERT_SETTINGS from system.server_settings, got {setting_names:?}"
    );

    let probe_id = Uuid::new_v4();
    let probe_key = format!("probe-replica-diagnostics:{probe_id}");
    sqlx::query(
        r#"
        INSERT INTO "Probe" (
            "_id", "createdAt", "updatedAt", "version", "name", "slug", "key",
            "isGlobalProbe", "connectionStatus", "lastAlive", "probeVersion", "reportedVersion"
        )
        VALUES ($1, NOW(), NOW(), 1, 'Global-R3', $2, $3, true, 'connected', NOW(), '18.8.0', '18.8.0')
        "#,
    )
    .bind(probe_id)
    .bind(format!("global-r3-{}", &probe_id.simple().to_string()[..8]))
    .bind(Uuid::new_v4().to_string())
    .execute(&pool)
    .await?;
    let replica_payload = json!({
        "instanceId": "probe-r3-pod-1",
        "hostname": "probe-r3-pod-1",
        "reportedVersion": "18.8.0",
        "reportedAt": Utc::now().to_rfc3339(),
        "receivedAt": Utc::now().to_rfc3339(),
        "uptimeSeconds": 600,
        "monitoringWorkers": 4,
        "monitorFetchLimit": 25,
        "invertedBatching": false,
        "monitorSlotsUsed": 2,
        "monitorSlotsTotal": 10,
        "syntheticSlotsUsed": 1,
        "syntheticSlotsTotal": 4,
        "syntheticWaiterCount": 0,
        "syntheticRejectedCount": 0,
        "devicePollSlotsUsed": 1,
        "devicePollSlotsTotal": 8,
        "devicePollSaturated": false,
        "monitorBatcherQueueSize": 3,
        "monitorBatcherDroppedCount": 0,
        "deviceBatcherQueueSize": 1,
        "deviceBatcherDroppedCount": 0,
        "eventLoopMaxDriftMs": 2500,
        "rssBytes": 128_000_000,
        "heapUsedBytes": 64_000_000,
        "icmpCapable": true,
        "playwrightReady": true,
        "devShmFreeBytes": 268_435_456,
        "helmDeployment": {
            "valuesPath": "probes.global",
            "autoscaler": "hpa",
            "maxReplicas": 6
        }
    });
    valkey
        .hash_set_with_expiry(
            &probe_key,
            "probe-r3-pod-1",
            &replica_payload.to_string(),
            Duration::from_secs(300),
        )
        .await?;

    let (st, _, pr) = send(
        &router,
        Method::GET,
        "/api/admin/health/probe-replicas",
        &auth_ref,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "probe-replicas failed: {pr}");
    assert_eq!(pr["checked"], true);
    let p_row = pr["probes"]
        .as_array()
        .and_then(|arr| arr.iter().find(|p| p["probeId"] == probe_id.to_string()))
        .ok_or("probe missing in probe-replicas")?;
    assert_eq!(p_row["replicas"][0]["hostname"], "probe-r3-pod-1");
    assert_eq!(
        p_row["replicas"][0]["issues"],
        json!(["high_event_loop_drift"])
    );
    assert_eq!(p_row["replicas"][0]["facts"]["monitorSlotsUsed"], 2);
    assert_eq!(p_row["replicas"][0]["facts"]["longestStallMs"], 2500);

    let (st, _, fl) = send(
        &router,
        Method::GET,
        "/api/admin/health/fleet",
        &auth_ref,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let fp = fl["globalProbes"]
        .as_array()
        .and_then(|arr| arr.iter().find(|p| p["id"] == probe_id.to_string()))
        .ok_or("probe missing in fleet")?;
    assert_eq!(fp["replicaCount"], 1);
    assert_eq!(fp["unhealthyReplicaCount"], 1);
    assert_eq!(fp["load"]["monitorSlotsUsed"], 2);
    assert_eq!(fp["load"]["resultsQueued"], 4);
    assert_eq!(fp["autoscaler"], "hpa");
    assert_eq!(fp["maxReplicas"], 6);

    let (st, _, ver) = send(
        &router,
        Method::GET,
        "/api/admin/health/versions",
        &auth_ref,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ver["server"]["build"], "abc123def");
    assert_eq!(ver["server"]["edition"], "Enterprise");
    let valkey_ds = ver["datastores"]
        .as_array()
        .and_then(|arr| arr.iter().find(|d| d["name"] == "Valkey"))
        .ok_or("Valkey datastore missing")?;
    assert!(
        valkey_ds["version"].as_str().is_some_and(|s| !s.is_empty()),
        "Valkey version must be populated from INFO server: {valkey_ds}"
    );
    let vp = ver["globalProbes"]
        .as_array()
        .and_then(|arr| arr.iter().find(|p| p["id"] == probe_id.to_string()))
        .ok_or("probe missing in versions")?;
    assert_eq!(vp["replicas"][0]["hostname"], "probe-r3-pod-1");
    assert_eq!(vp["replicas"][0]["version"], "18.8.0");
    let _ = valkey.delete(&probe_key).await;

    // 5. #16538: Self-monitoring full provisioning, decryption parity, Service.lastSeenAt, Cloud refusal, lock contention.
    let (st, _, sm_on) = send(
        &router,
        Method::POST,
        "/api/admin/self-monitoring",
        &auth_ref,
        Some(json!({ "enabled": true })),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "self-monitoring turn on failed: {sm_on}"
    );
    assert_eq!(sm_on["isAvailable"], true);
    assert_eq!(sm_on["enabled"], true);
    assert_eq!(sm_on["project"]["name"], SELF_MONITORING_PROJECT_NAME);
    assert_eq!(sm_on["dashboard"]["name"], SELF_MONITORING_DASHBOARD_NAME);
    // Its widgets are those of the OneUptime template, whose metrics this server sends.
    let dashboard_id = sm_on["dashboard"]["id"].as_str().ok_or("dashboard.id")?;
    let made: Value =
        sqlx::query_scalar(r#"SELECT "dashboardViewConfig" FROM "Dashboard" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(dashboard_id)?)
            .fetch_one(&pool)
            .await?;
    let template = template_view_config("OneUptime").ok_or("template")?;
    let shown = |config: &Value| -> Vec<Value> {
        let widgets = config["components"].as_array().into_iter().flatten();
        widgets.map(|widget| widget["arguments"].clone()).collect()
    };
    assert!(shown(&template).len() > 10, "{template}");
    assert_eq!(shown(&made), shown(&template));
    assert_eq!(
        sm_on["ingestionKey"]["name"],
        SELF_MONITORING_INGESTION_KEY_NAME
    );
    assert_eq!(sm_on["isIngestionKeyUsable"], true);
    // Its monitors need statuses, which nothing gives the project here. Once it has some, turning
    // it on again makes them.
    assert_eq!(sm_on["monitors"], json!([]));
    let sm_project: Uuid = Uuid::parse_str(sm_on["project"]["id"].as_str().ok_or("project.id")?)?;
    for (name, priority, up, down) in [
        ("Operational", 1, true, false),
        ("Degraded", 2, false, false),
        ("Offline", 3, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("version", "projectId", "name", "slug", "color",
                   "priority", "isOperationalState", "isOfflineState")
               VALUES (1, $1, $2, $2, '#22c55e', $3, $4, $5)"#,
        )
        .bind(sm_project)
        .bind(name)
        .bind(priority)
        .bind(up)
        .bind(down)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("version", "projectId", "name", "slug", "color", "order")
           VALUES (1, $1, 'High', 'high', '#ef4444', 1), (1, $1, 'Low', 'low', '#f59e0b', 2)"#,
    )
    .bind(sm_project)
    .execute(&pool)
    .await?;
    let made_before = sm_on;
    let (st, _, sm_on) = send(
        &router,
        Method::POST,
        "/api/admin/self-monitoring",
        &auth_ref,
        Some(json!({ "enabled": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{sm_on}");
    assert_eq!(sm_on["monitors"].as_array().map(Vec::len), Some(6));
    for kept in ["project", "dashboard", "ingestionKey"] {
        assert_eq!(sm_on[kept]["id"], made_before[kept]["id"], "{kept}");
    }
    // Each waits as long as the chart's rule does, and its alert says which process, queue or job
    // it is about (#18001).
    let (monitor_type, steps): (String, Value) = sqlx::query_as(
        r#"SELECT "monitorType", "monitorSteps" FROM "Monitor"
           WHERE "projectId" = $1 AND "name" = 'OneUptimeDatabaseConnectionsWaiting'"#,
    )
    .bind(sm_project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(monitor_type, "Metrics");
    let (operational, degraded, severity): (Uuid, Uuid, Uuid) = sqlx::query_as(
        r#"SELECT
               (SELECT "_id" FROM "MonitorStatus" WHERE "projectId" = $1 AND "isOperationalState"),
               (SELECT "_id" FROM "MonitorStatus" WHERE "projectId" = $1
                   AND NOT "isOperationalState" AND NOT "isOfflineState" ORDER BY "priority" LIMIT 1),
               (SELECT "_id" FROM "AlertSeverity" WHERE "projectId" = $1
                   ORDER BY "order" OFFSET 1 LIMIT 1)"#,
    )
    .bind(sm_project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        steps["value"]["defaultMonitorStatusId"],
        operational.to_string()
    );
    let step = &steps["value"]["monitorStepsInstanceArray"][0]["value"];
    assert_eq!(step["metricMonitor"]["rollingTime"], "Past 10 Minutes");
    let criteria = &step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"];
    assert_eq!(criteria["monitorStatusId"], degraded.to_string());
    let every_value = &criteria["filters"][0]["metricMonitorOptions"]["metricAggregationType"];
    assert_eq!(every_value, "All Values");
    let alert = &criteria["alerts"][0];
    assert_eq!(alert["alertSeverityId"]["value"], severity.to_string());
    let text = alert["description"].as_str().unwrap_or_default();
    assert!(text.starts_with("Queries in {{pod}} wait"), "{text}");
    assert!(
        text.ends_with("monitor-oneuptime#oneuptimedatabaseconnectionswaiting"),
        "{text}"
    );

    // Verify stored TelemetryIngestionKey decrypts cleanly and its secretKeyHash matches.
    let key_id: Uuid = Uuid::parse_str(
        sm_on["ingestionKey"]["id"]
            .as_str()
            .ok_or("ingestionKey.id")?,
    )?;
    let (stored_secret, stored_hash): (String, String) = sqlx::query_as(
        r#"SELECT "secretKey", "secretKeyHash" FROM "TelemetryIngestionKey" WHERE "_id" = $1"#,
    )
    .bind(key_id)
    .fetch_one(&pool)
    .await?;
    assert!(stored_secret.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX));
    let decrypted = ou_crypto::decrypt_strict(&stored_secret, encryption_secret)
        .ok_or("not encrypted with this secret")?;
    assert_eq!(
        stored_hash,
        ou_crypto::legacy_hash_bare(&decrypted.to_ascii_lowercase(), encryption_secret)
    );

    // Insert a Service with distinct `lastSeenAt` vs `updatedAt` and verify `GET` reads `lastSeenAt`.
    let project_id: Uuid = Uuid::parse_str(sm_on["project"]["id"].as_str().ok_or("project.id")?)?;
    let expected_last_seen = Utc::now() - ChronoDuration::hours(2);
    sqlx::query(
        r#"
        INSERT INTO "Service" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "lastSeenAt")
        VALUES ($1, NOW(), NOW(), 1, $2, 'oneuptime-app', 'oneuptime-app', $3)
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(expected_last_seen)
    .execute(&pool)
    .await?;
    let (st, _, sm_after_svc) = send(
        &router,
        Method::GET,
        "/api/admin/self-monitoring",
        &auth_ref,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let svc_last_seen = sm_after_svc["services"][0]["lastSeenAt"]
        .as_str()
        .ok_or("service lastSeenAt")?;
    let parsed_last_seen = chrono::DateTime::parse_from_rfc3339(svc_last_seen)?;
    assert!(
        (parsed_last_seen.timestamp() - expected_last_seen.timestamp()).abs() <= 2,
        "must read Service.lastSeenAt, not updatedAt"
    );

    // Turning off preserves provisioned IDs and writes SelfMonitoringTurnedOff audit entry.
    let (st, _, sm_off) = send(
        &router,
        Method::POST,
        "/api/admin/self-monitoring",
        &auth_ref,
        Some(json!({ "enabled": false })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sm_off["enabled"], false);
    assert_eq!(sm_off["project"]["id"], sm_on["project"]["id"]);
    assert_eq!(sm_off["dashboard"]["id"], sm_on["dashboard"]["id"]);
    assert_eq!(sm_off["monitors"].as_array().map(Vec::len), Some(6));
    let sm_audit: Vec<String> = sqlx::query_scalar(
        r#"SELECT "eventType" FROM "InstanceHealthLog" WHERE "eventType" IN ('SelfMonitoringTurnedOn', 'SelfMonitoringTurnedOff') ORDER BY "createdAt" ASC"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        sm_audit,
        [
            "SelfMonitoringTurnedOn",
            "SelfMonitoringTurnedOn",
            "SelfMonitoringTurnedOff"
        ]
    );

    // Somebody else is turning it on or off: refused, also on a server without Valkey (#17585).
    let own_cache = Arc::new(LocalCacheBackend::new(1_000));
    for cache in [valkey.clone() as Arc<dyn CacheBackend>, own_cache] {
        let locks = Semaphore::from_backend(cache.as_valkey());
        let held = locks
            .lock(LockRequest::new("self-monitoring", "setup"))
            .await?;
        let busy_router = build_admin_router(state.clone().with_cache(cache));
        let (st, _, busy_body) = send(
            &busy_router,
            Method::POST,
            "/api/admin/self-monitoring",
            &auth_ref,
            Some(json!({ "enabled": true })),
        )
        .await?;
        locks.release(&held).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(busy_body["error"], SELF_MONITORING_BUSY_MESSAGE);
    }

    // Cloud (`is_billing_enabled = true`) -> GET says isAvailable: false, POST { enabled: true } -> 400.
    let cloud_state = state.clone().with_health_settings(HealthSettings {
        is_billing_enabled: true,
        ..HealthSettings::default()
    });
    let cloud_router = build_admin_router(cloud_state);
    let (st, _, cloud_get) = send(
        &cloud_router,
        Method::GET,
        "/api/admin/self-monitoring",
        &auth_ref,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cloud_get["isAvailable"], false);

    let (st, _, cloud_post) = send(
        &cloud_router,
        Method::POST,
        "/api/admin/self-monitoring",
        &auth_ref,
        Some(json!({ "enabled": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(cloud_post["error"], SELF_MONITORING_ON_CLOUD_MESSAGE);

    Ok(())
}
