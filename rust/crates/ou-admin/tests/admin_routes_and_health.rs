//! Comprehensive live PostgreSQL, ClickHouse, and Valkey DB 3 integration tests
//! for `ou-admin` (#14023):
//! - Master-admin auth guard across all `/api/admin/*` routes
//! - `GET /metrics/probe-scheduling` over live `"Probe"`, `"MonitorProbe"`, and Valkey
//! - `GET /api/admin/health` & `GET /status/health` with real `PgInstallationHealthFindings`
//! - `GET`/`POST /api/admin/log-level` & `POST /api/admin/log-level/end`
//! - `GET /api/admin/configuration` secret redaction & placeholder detection
//! - `GET`/`POST /api/admin/self-monitoring` with live `"GlobalConfig"` & `"Probe"` heartbeats

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt as _;
use ou_admin::admin_configuration::AdminConfigSnapshot;
use ou_admin::admin_log_level::DynamicLogLevelController;
use ou_admin::admin_self_monitoring::SELF_MONITORING_ENABLED_REQUIRED_MESSAGE;
use ou_admin::certificates::EncryptionSecrets;
use ou_admin::health_findings::HealthThresholds;
use ou_admin::{build_admin_router, AdminServices, AdminSettings, AdminState};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, UserSessionClaims};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_jobs::{EnqueueJob, PgJobQueue};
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

#[tokio::test]
async fn admin_routes_enforce_master_admin_auth_via_auth_resolver() -> TestResult {
    let Some((_db, pool)) = fresh_pg().await? else {
        return Ok(());
    };

    let master_id = Uuid::new_v4();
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

    let cache_key = format!("test-admin-probe-sched:{}", Uuid::new_v4().simple());
    valkey
        .set(
            &cache_key,
            json!([
                {
                    "queueDepth": 4,
                    "running": 2,
                    "slots": 16,
                    "slotWaitP95Ms": 12.5,
                    "slotWaitMaxMs": 30.0,
                    "refusedLastMinute": 1,
                    "reconnectsAskedLastMinute": 0,
                    "monitorTestQueueDepth": 1,
                    "monitorsHandedOutLastMinute": 7,
                    "dispatchLagP95Seconds": 3.5
                }
            ])
            .to_string(),
            Duration::from_secs(60),
        )
        .await?;

    let state = base_admin_state(pool)
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
        .with_probe_scheduling_cache_key(cache_key.clone());
    let router = build_admin_router(state);

    // Unauthenticated call succeeds (matching Node /metrics/probe-scheduling).
    let (status, _, body) =
        send(&router, Method::GET, "/metrics/probe-scheduling", &[], None).await?;
    let _ = valkey.delete(&cache_key).await;

    assert_eq!(status, StatusCode::OK, "body={body}");
    assert_eq!(body["fleetWide"], true);
    assert_eq!(body["replicasReporting"], 1);
    assert_eq!(body["probesTotal"], 2);
    assert_eq!(body["probesConnected"], 1);
    assert_eq!(body["monitorProbesEnabled"], 3);
    assert_eq!(body["overdueMonitorProbes"], 2);
    assert_eq!(body["queueDepth"], 6); // 4 from Valkey + 2 overdue in PG
    assert_eq!(body["running"], 2);
    assert_eq!(body["slots"], 16);
    assert_eq!(body["monitorsHandedOutPerMinute"], 8); // 7 from Valkey + 1 recent ping in PG
    assert!(
        body["dispatchLagMaxSeconds"].as_f64().unwrap_or(0.0) >= 40.0,
        "expected >=40s lag, got {}",
        body["dispatchLagMaxSeconds"]
    );
    assert!(
        body["dispatchLagP50Seconds"].as_f64().unwrap_or(0.0) >= 14.0,
        "expected >=14s p50 lag, got {}",
        body["dispatchLagP50Seconds"]
    );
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

    let auth = Arc::new(InMemoryAuthResolver::new("health-jwt-secret"));
    let master_jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: Uuid::new_v4().to_string(),
        session_id: Some("sess-h".to_string()),
        is_master_admin: true,
        exp: Some((Utc::now() + ChronoDuration::hours(1)).timestamp()),
    })?;
    let auth_hdr = format!("Bearer {master_jwt}");

    let thresholds = HealthThresholds {
        queue_backlog_warn: 2,
        queue_backlog_fix: 4,
        dead_letter_fix: 5,
        disk_warn_percent: 99.0,
        disk_fix_percent: 99.9,
        expected_migrated_version: None,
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
    assert_eq!(ah_body["status"], "healthy");
    assert_eq!(ah_body["postgres"]["reachable"], true);
    assert_eq!(ah_body["clickhouse"]["reachable"], true);
    assert_eq!(ah_body["valkey"]["reachable"], true);
    assert_eq!(ah_body["queues"]["tablePresent"], true);
    assert!(ah_body["system"]["cpuCount"].as_u64().unwrap_or(0) >= 1);

    // 2. Degraded state: enqueue 2 jobs -> hits queue_backlog_warn=2 (Warn, not Fix).
    for i in 0..2 {
        jobs.enqueue(&EnqueueJob::new("Workflow", json!({ "n": i })))
            .await?;
    }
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
    assert_eq!(ah_body["queues"]["queued"], 2);
    // Warn does not fail external /status/health (matches Node judgeStatusHealth).
    let (sh_status, _, sh_body) =
        send(&router_warn, Method::GET, "/status/health", &[], None).await?;
    assert_eq!(sh_status, StatusCode::OK);
    assert_eq!(sh_body["status"], "ok");

    // 3. Unhealthy state: enqueue 2 more jobs (total 4 >= queue_backlog_fix=4) -> Fix -> unhealthy & 503 degraded!
    for i in 2..4 {
        jobs.enqueue(&EnqueueJob::new("Workflow", json!({ "n": i })))
            .await?;
    }
    let router_fix = make_router(Arc::clone(&clickhouse));
    let (ah_status, _, ah_body) = send(
        &router_fix,
        Method::GET,
        "/api/admin/health",
        &[("authorization", auth_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(ah_status, StatusCode::OK);
    assert_eq!(ah_body["status"], "unhealthy");
    assert_eq!(ah_body["statusHealth"], "degraded");

    let (sh_status, _, sh_body) =
        send(&router_fix, Method::GET, "/status/health", &[], None).await?;
    assert_eq!(sh_status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(sh_body["status"], "degraded");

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
    let has_ch_finding = bad_ch_body["findings"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|f| f["id"] == "clickhouse-unreachable"));
    assert!(has_ch_finding, "expected clickhouse-unreachable finding");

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

    let reloaded_levels = Arc::new(Mutex::new(Vec::<LevelFilter>::new()));
    let log_prefix = format!("test-log-lvl-{}-", Uuid::new_v4().simple());
    let controller = Arc::new(
        DynamicLogLevelController::new("INFO")
            .with_key_prefix(log_prefix.clone())
            .with_reload_callback({
                let rec = Arc::clone(&reloaded_levels);
                Arc::new(move |filter| rec.lock().push(filter))
            }),
    );

    let state = base_admin_state(pool.clone())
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

    // Invalid minutes rejected with 400.
    let (st, _, _) = send(
        &router,
        Method::POST,
        "/api/admin/log-level",
        &[("authorization", auth_hdr.as_str())],
        Some(json!({ "service": "app", "level": "DEBUG", "minutes": 500 })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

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
    assert_eq!(reloaded_levels.lock().as_slice(), &[LevelFilter::DEBUG]);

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
    assert_eq!(
        reloaded_levels.lock().as_slice(),
        &[LevelFilter::DEBUG, LevelFilter::INFO]
    );
    let _ = valkey.delete(&format!("{log_prefix}app")).await;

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

    let rows = cfg_body["rows"].as_array().ok_or("missing rows")?;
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

    let otlp_row = find_row("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT").ok_or("missing otlp row")?;
    assert_eq!(otlp_row["value"], "https://oteluser:***@otel.acme.io/v1");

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
    let heartbeats = sm_body["probeHeartbeats"]
        .as_array()
        .ok_or("missing probeHeartbeats")?;
    assert_eq!(heartbeats.len(), 1);
    assert_eq!(heartbeats[0]["name"], "Global-1");
    assert_eq!(heartbeats[0]["isGlobalProbe"], true);
    assert_eq!(heartbeats[0]["connectionStatus"], "connected");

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
