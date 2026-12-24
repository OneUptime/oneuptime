//! A whole server without Valkey, as everybody runs it who has one machine: what it told a sender
//! it received is not in its memory alone.

use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::Router;
use chrono::Utc;
use ou_admin::delivery_ledger::ON_CALL_PAGES_FAILING_MIN_COUNT;
use ou_admin::process_registry::{
    self, record_fatal_end_under, FatalEnd, ProcessIdentity, ProcessRegistryKeys,
};
use ou_admin::realtime_connections::{
    self, RealtimeConnectionErrorKind, REALTIME_CONNECTION_ERRORS_WARN_COUNT,
};
use ou_admin::telemetry_refusals::{TelemetryIngestRefusalsFleet, TelemetryIngestRefusalsWrite};
use ou_app::boot::{self, BootPolicy};
use ou_app::features::{Composition, Routes};
use ou_app::kept_keys::{copied_keys_start, KEPT_IN_POSTGRES};
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheStructures};
use ou_db_ch::insert_refusals;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseError;
use ou_db_pg::{disk_full_writes, find_table, InteractionProps};
use ou_delivery_ledger::{
    DeliveryChannel, DeliveryConfig, DeliveryLedger, DeliveryOutcome, LedgerKey, LedgerRecord,
};
use ou_domain_incidents::policy_runs::in_flight::{
    cache_key, LEVELS_IN_FLIGHT_NAMESPACE, MOVE_ONS_IN_FLIGHT_NAMESPACE, PAGES_AGAIN_IN_FLIGHT_KEY,
    PAGES_AGAIN_IN_FLIGHT_NAMESPACE, STARTED_FEEDS_PENDING_NAMESPACE,
};
use ou_notifications::rules::ON_CALL_RULE_CLAIM_CACHE_NAMESPACE;
use ou_telemetry::auth::{BudgetSignal, DISABLED_INGESTION_KEY_MESSAGE};
use ou_telemetry::ingest_attribution::counter::{
    read_usage, settle, usage_bucket_id, Settlement, UsageEntry,
};
use ou_telemetry::openstack_log_defaults::ensure_for_project;
use ou_telemetry::TelemetryInsertBackpressure;
use ou_telemetry_jobs::rum::tombstone::ERASED_SESSIONS_NAMESPACE;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{
    composition, get, master_admin_cookie, on_a_stack_of_its_own, post_json, Services, TestResult,
    LIMIT,
};

const ENCRYPTION_SECRET: &str = concat!("without-valkey-", "encryption-0123456789");
const CLUSTER_KEY: &str = concat!("without-valkey-", "cluster-0123456789");
pub const REGISTER_PROBE_KEY: &str = concat!("without-valkey-", "probes-0123456789");

/// The incident a monitor opens, and the status it takes.
pub struct Opens<'a> {
    pub title: &'a str,
    pub status: &'a str,
    pub severity: &'a str,
    pub policies: &'a [&'a str],
}

/// The steps of a monitor that opens an incident when `filter` holds.
pub fn monitor_steps(filter: &Value, opens: &Opens<'_>) -> Value {
    json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": { "id": "step", "monitorCriteria": {
                "_type": "MonitorCriteria",
                "value": { "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "down",
                        "name": "Down",
                        "filterCondition": "All",
                        "filters": [filter],
                        "changeMonitorStatus": true,
                        "monitorStatusId": opens.status,
                        "createIncidents": true,
                        "incidents": [{
                            "id": "opened",
                            "title": opens.title,
                            "description": "",
                            "incidentSeverityId": opens.severity,
                            "onCallPolicyIds": opens.policies,
                        }],
                    },
                }] },
            } },
        }] },
    })
}

/// A project with two Incoming Request monitors, which open an incident when a request says that
/// something is down: the key of each.
async fn monitors(pool: &PgPool) -> TestResult<[String; 2]> {
    let [project, offline, severity] = [(); 3].map(|()| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{project}', 1, 'Shop', 'shop-{project}');
           INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState")
           VALUES (gen_random_uuid(), 1, '{project}', 'Operational', 'operational-{project}', '#22c55e', 1, TRUE, FALSE),
                  ('{offline}', 1, '{project}', 'Offline', 'offline-{project}', '#ef4444', 2, FALSE, TRUE);
           INSERT INTO "IncidentState" ("version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES (1, '{project}', 'Identified', 'identified-{project}', '#ef4444', 1, TRUE, FALSE, FALSE),
                  (1, '{project}', 'Resolved', 'resolved-{project}', '#22c55e', 2, FALSE, FALSE, TRUE);
           INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('{severity}', 1, '{project}', 'Critical', 'critical-{project}', '#ef4444', 1);"#,
    )))
    .execute(pool)
    .await?;
    let says_down = json!({ "checkOn": "Request Body", "filterType": "Contains", "value": "down" });
    let opens = Opens {
        title: "{{requestBody.host}} is down",
        status: &offline.to_string(),
        severity: &severity.to_string(),
        policies: &[],
    };
    let steps = monitor_steps(&says_down, &opens);
    let keys = [(); 2].map(|()| Uuid::new_v4().to_string());
    for key in &keys {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType", "monitorSteps",
                   "incomingRequestSecretKey", "incomingRequestSecretKeyHash", "currentMonitorStatusId")
               SELECT 1, $1, 'Alerts', $3, 'Incoming Request', $2, $3, $4, "_id"
               FROM "MonitorStatus" WHERE "projectId" = $1 AND "isOperationalState""#,
        )
        .bind(project)
        .bind(&steps)
        .bind(ou_crypto::encrypt(key, ENCRYPTION_SECRET))
        .bind(ou_crypto::legacy_hash_bare(key, ENCRYPTION_SECRET))
        .execute(pool)
        .await?;
    }
    Ok(keys)
}

/// A server of `role` on the test's datastores, all but the Valkey. Its webhooks reach the test.
pub async fn server(services: &Services, clickhouse: &str, role: &str) -> TestResult<Composition> {
    let settings = [
        ("APP_ROLE", role),
        ("CLICKHOUSE_DATABASE", clickhouse),
        ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
        ("ONEUPTIME_SECRET", CLUSTER_KEY),
        ("REGISTER_PROBE_KEY", REGISTER_PROBE_KEY),
        ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
        ("VALKEY_HOST", ""),
    ];
    let server = composition(services, &settings).await?;
    assert!(server.datastores.cache.is_none());
    Ok(server)
}

/// Starts `server` as its boot does: its routes answer then, and it says that it runs.
pub async fn booted(server: &Composition) -> TestResult<Routes> {
    let routes = Routes::default();
    let steps = vec![routes.step(server.clone())];
    let boot = boot::start(steps, BootPolicy::default(), "OneUptime".to_string());
    let since = Instant::now();
    while let Some(step) = boot.waiting_for() {
        assert!(since.elapsed() < LIMIT, "it still waits for {step}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(routes)
}

/// An ingestion key of `project`'s that takes `per_minute` requests: its id and its secret.
async fn ingestion_key(
    pool: &PgPool,
    project: Uuid,
    per_minute: Option<i32>,
) -> TestResult<(Uuid, String)> {
    let (id, secret) = (Uuid::new_v4(), Uuid::new_v4().to_string());
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey"
           ("_id", "version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled", "requestsPerMinuteLimit")
           VALUES ($1, 1, $2, 'Agents', $3, $4, 'Server', TRUE, $5)"#,
    )
    .bind(id)
    .bind(project)
    .bind(ou_crypto::encrypt(&secret, ENCRYPTION_SECRET))
    .bind(ou_crypto::legacy_hash_bare(&secret, ENCRYPTION_SECRET))
    .bind(per_minute)
    .execute(pool)
    .await?;
    Ok((id, secret))
}

/// Two alerts are answered with 200, the second while the server stops already. The next server
/// judges each of them once (#17510).
#[test]
fn an_alert_answered_with_200_is_judged_by_the_server_that_starts_next() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let Some((clickhouse, _)) = fresh_clickhouse_tables(&["MonitorLogV4"]).await? else {
            return Ok(());
        };
        let clickhouse = clickhouse.database();
        let pool = services.db.connect().await?;
        let keys = monitors(&pool).await?;

        // It takes requests and works on none of them, so both wait as it ends.
        let first = server(&services, clickhouse, "ingest").await?;
        let (routes, _) = first.mount().await?;
        for (key, host) in keys.iter().zip(["web-1", "web-2"]) {
            let alert = json!({ "host": host, "status": "down" });
            let uri = format!("/incoming-request/{key}");
            let answer = post_json(&routes, &uri, &alert, &[]).await?;
            assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
            first.gate.begin_shutdown();
        }
        first.drain_background_tasks(Duration::from_secs(5)).await;
        drop(first);

        let second = server(&services, clickhouse, "all").await?;
        let _routes = second.mount().await?;
        let started = Instant::now();
        loop {
            let (titles, waiting): (Vec<String>, i64) = sqlx::query_as(
                r#"SELECT ARRAY(SELECT "title"::text FROM "Incident" ORDER BY "title"),
                          (SELECT COUNT(*) FROM "ou_jobs"
                           WHERE "status" IN ('queued', 'running') AND "queue" = 'MonitorIngest')"#,
            )
            .fetch_one(&pool)
            .await?;
            if waiting == 0 && titles.len() >= 2 {
                assert_eq!(titles, ["web-1 is down", "web-2 is down"]);
                break;
            }
            assert!(started.elapsed() < LIMIT, "{titles:?}, {waiting} jobs wait");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        second.gate.begin_shutdown();
        second.drain_background_tasks(Duration::from_secs(5)).await;
        pool.close().await;
        Ok(())
    })
}

/// What says that pages are under way is not in the memory of a server without Valkey, so the next
/// server finishes what this one is killed in the middle of. One that was given a Valkey since
/// goes on with it there (#17552).
#[test]
fn a_page_under_way_is_known_to_the_server_that_starts_next() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let run = Uuid::new_v4().to_string();
        let under_way = [
            (LEVELS_IN_FLIGHT_NAMESPACE, run.as_str()),
            (MOVE_ONS_IN_FLIGHT_NAMESPACE, &run),
            (PAGES_AGAIN_IN_FLIGHT_NAMESPACE, PAGES_AGAIN_IN_FLIGHT_KEY),
            (STARTED_FEEDS_PENDING_NAMESPACE, &run),
            (ON_CALL_RULE_CLAIM_CACHE_NAMESPACE, &run),
        ]
        .map(|(namespace, name)| cache_key(namespace, name));

        let first = server(&services, "default", "all").await?;
        for key in &under_way {
            let cache = first.datastores.cache_backend();
            cache.set(key, run.clone(), Duration::from_secs(60)).await?;
        }
        drop(first);
        let next = server(&services, "default", "all").await?;
        for key in &under_way {
            let kept = next.datastores.cache_backend().get(key).await?;
            assert_eq!(kept.as_ref(), Some(&run), "{key}");
        }
        drop(next);

        let with_valkey = composition(&services, &[]).await?;
        let Some(valkey) = with_valkey.datastores.cache.clone() else {
            return Err("this server has no Valkey".into());
        };
        with_valkey
            .datastores
            .take_over_kept_values(&with_valkey.env)
            .await;
        for key in &under_way {
            assert_eq!(valkey.take(key).await?.as_ref(), Some(&run), "{key}");
        }
        let without = server(&services, "default", "all").await?;
        for key in &under_way {
            let kept = without.datastores.cache_backend().get(key).await?;
            assert_eq!(kept, None, "{key} is Valkey's now");
        }
        Ok(())
    })
}

/// OpenStack's default log filters come once: whoever deleted them does not get them back from
/// the server that starts next, and the lines they want to keep are kept (#17567).
#[test]
fn deleted_openstack_filters_do_not_come_back_with_a_restart() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let project = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Cloud', 'cloud')"#)
            .bind(project)
            .execute(&pool)
            .await?;
        for (server_starts, filters_and_rules) in [("first", (3, 4)), ("next", (0, 0))] {
            let server = server(&services, "default", "all").await?;
            ou_telemetry::server_cache::configure(server.datastores.server_cache());
            // What the ingest does with each batch of OpenStack logs.
            ensure_for_project(&pool, &project.to_string()).await;
            let added: (i64, i64) = sqlx::query_as(
                r#"SELECT (SELECT count(*) FROM "LogDropFilter"), (SELECT count(*) FROM "LogScrubRule")"#,
            )
            .fetch_one(&pool)
            .await?;
            assert_eq!(added, filters_and_rules, "{server_starts}");
            sqlx::raw_sql(r#"DELETE FROM "LogDropFilter"; DELETE FROM "LogScrubRule";"#)
                .execute(&pool)
                .await?;
        }
        Ok(())
    })
}

/// An ingestion key that somebody switches off is refused by the ingest that took it a moment
/// ago, not once a minute is over (#17578).
#[test]
fn an_ingestion_key_switched_off_is_refused_at_once() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let server = server(&services, "default", "all").await?;
        let (routes, _) = server.mount().await?;
        let project = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', 'shop')"#)
            .bind(project)
            .execute(&server.datastores.postgres)
            .await?;
        let (id, key) = ingestion_key(&server.datastores.postgres, project, None).await?;
        let logs = json!({ "resourceLogs": [] });
        let token = [("x-oneuptime-token", key.as_str())];
        let taken = post_json(&routes, "/otlp/v1/logs", &logs, &token).await?;
        assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);

        let table = find_table("TelemetryIngestionKey").ok_or("no table")?;
        let mut off = serde_json::Map::new();
        off.insert("isEnabled".to_string(), json!(false));
        let mut props = InteractionProps::root();
        props.tenant_id = Some(project.to_string());
        let database = server.database.service();
        database
            .update_one_by_id(table, id, off, None, &props)
            .await?;
        let started = Instant::now();
        loop {
            let answer = post_json(&routes, "/otlp/v1/logs", &logs, &token).await?;
            if answer.status != StatusCode::OK {
                assert_eq!(answer.json()?["message"], DISABLED_INGESTION_KEY_MESSAGE);
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(5), "still taken");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        server.gate.begin_shutdown();
        server.drain_background_tasks(Duration::from_secs(5)).await;
        Ok(())
    })
}

/// What a key may send in a minute and a project in a day is held to, whichever way it comes in,
/// and the server that starts next goes on with the day (#17577).
#[test]
fn a_keys_limit_and_a_days_budget_are_held_to_without_valkey() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let first = server(&services, "default", "all").await?;
        let (routes, _) = first.mount().await?;
        let pool = first.datastores.postgres.clone();
        let project = Uuid::new_v4();
        // A kilobyte of logs a day.
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "logsDailyIngestionBudgetInGB")
               VALUES ($1, 1, 'Shop', 'shop', 1.0 / 1024 / 1024)"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;

        // A key that may send two requests a minute, of three that came within one.
        let otlp = ("/otlp/v1/metrics", json!({ "resourceMetrics": [] }));
        let loki = ("/telemetry/loki/api/v1/push", json!({ "streams": [] }));
        loop {
            let (_, key) = ingestion_key(&pool, project, Some(2)).await?;
            let token = [("x-oneuptime-token", key.as_str())];
            let minute = Utc::now().timestamp() / 60;
            let mut refused = Vec::new();
            for (uri, body) in [&otlp, &loki, &otlp] {
                let answer = post_json(&routes, uri, body, &token).await?;
                refused.push(answer.status == StatusCode::TOO_MANY_REQUESTS);
            }
            if Utc::now().timestamp() / 60 == minute {
                assert_eq!(refused, [false, false, true]);
                break;
            }
        }

        let (_, key) = ingestion_key(&pool, project, None).await?;
        let token = [("x-oneuptime-token", key.as_str())];
        let now = Utc::now().timestamp_nanos_opt().ok_or("no time")?;
        let logs = json!({ "resourceLogs": [{ "scopeLogs": [{ "logRecords": [{
            "timeUnixNano": now.to_string(),
            "body": { "stringValue": "an order was placed ".repeat(200) },
        }] }] }] });
        let by_loki = json!({ "streams": [{
            "stream": { "service_name": "checkout" },
            "values": [[now.to_string(), "an order was placed"]],
        }] });
        let taken = post_json(&routes, "/otlp/v1/logs", &logs, &token).await?;
        assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
        for (uri, body) in [("/otlp/v1/logs", &logs), (loki.0, &by_loki)] {
            let refused = post_json(&routes, uri, body, &token).await?;
            assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
        }
        let cookie = master_admin_cookie(&pool, &first.env).await?;
        let today = format!("/api/telemetry-ingestion-budget/admin/projects/{project}");
        let today = get(&routes, &today, &[("cookie", &cookie)]).await?.json()?;
        assert_eq!(today["countersAvailable"], true, "{today}");
        assert_eq!(
            today["project"]["signals"][0]["state"], "exhausted",
            "{today}"
        );

        // What a service sent lately, which a job posts within minutes.
        let sent = UsageEntry {
            signal_slug: "logs".to_string(),
            resource_type: "OpenTelemetry".to_string(),
            resource_id: Uuid::new_v4().to_string(),
            resource_name: "checkout".to_string(),
            bytes: 4_000,
        };
        let project = project.to_string();
        let later = Utc::now() + chrono::Duration::hours(1);
        let usage = Settlement {
            project_id: &project,
            signal: BudgetSignal::Logs,
            day_id: "",
            day_ttl_seconds: 60,
            now: later,
            scopes: &[],
            usage: &[(sent.field(), sent.bytes)],
        };
        settle(&*first.datastores.cache_backend(), &usage).await?;
        first.gate.begin_shutdown();
        first.drain_background_tasks(Duration::from_secs(5)).await;
        drop(first);

        let next = server(&services, "default", "all").await?;
        let (routes, _) = next.mount().await?;
        let refused = post_json(&routes, "/otlp/v1/logs", &logs, &token).await?;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.body);
        let cache = next.datastores.cache_backend();
        let usage = read_usage(&*cache, usage_bucket_id(later), &[project]).await?;
        assert_eq!(usage, [[sent]]);
        next.gate.begin_shutdown();
        next.drain_background_tasks(Duration::from_secs(5)).await;
        Ok(())
    })
}

/// An on-call page a provider refused.
fn failed_page() -> LedgerRecord {
    LedgerRecord {
        key: LedgerKey {
            channel: DeliveryChannel::Sms,
            config: DeliveryConfig::Server,
            is_on_call_page: true,
            outcome: DeliveryOutcome::Failed,
            reason: String::new(),
        },
        project_id: None,
        at: None,
    }
}

/// Everything goes wrong at once on `server`, each thing said by the part that meets it.
async fn everything_fails(server: &Composition) -> TestResult {
    for _ in 0..ON_CALL_PAGES_FAILING_MIN_COUNT {
        ou_delivery_ledger::record(failed_page());
    }
    let no_space =
        "DO $$ BEGIN RAISE EXCEPTION 'could not extend file' USING ERRCODE = '53100'; END $$";
    if let Err(refused) = sqlx::raw_sql(no_space)
        .execute(&server.datastores.postgres)
        .await
    {
        disk_full_writes::record(&refused);
    }
    let no_space = "Code: 243. DB::Exception: Cannot reserve 1.00 MiB. (NOT_ENOUGH_SPACE)";
    insert_refusals::record("LogItemV2", &ClickHouseError::Http(no_space.to_string()));
    TelemetryInsertBackpressure::new(server.datastores.cache_backend())
        .record()
        .await;
    TelemetryIngestRefusalsFleet::new(server.datastores.app_cache())
        .publish(&TelemetryIngestRefusalsWrite {
            read_at: Utc::now().timestamp_millis(),
            wal_high_water_percent: 90,
            wal_release_percent: 72,
            is_refusing_all_for_wal: true,
            wal_used_bytes: Some(95),
            wal_max_bytes: Some(100),
            ..Default::default()
        })
        .await;
    let connections = realtime_connections::running().ok_or("no live updates")?;
    for _ in 0..=REALTIME_CONNECTION_ERRORS_WARN_COUNT {
        connections.record_refusal(RealtimeConnectionErrorKind::UpgradeNotForwarded);
    }
    connections.flush().await;
    Ok(())
}

/// What Health answers once it finds each of `findings`, which are written as they happen.
pub async fn health_that_finds(
    routes: &Router,
    cookie: &str,
    findings: &[&str],
) -> TestResult<Value> {
    let started = Instant::now();
    loop {
        let health = get(routes, "/api/admin/health", &[("cookie", cookie)]).await?;
        assert_eq!(health.status, StatusCode::OK, "{}", health.body);
        let health = health.json()?;
        let found: Vec<&str> = health["findings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|finding| finding["id"].as_str())
            .collect();
        let missing: Vec<&&str> = findings
            .iter()
            .filter(|id| !found.iter().any(|found| found.starts_with(**id)))
            .collect();
        if missing.is_empty() {
            return Ok(health);
        }
        assert!(started.elapsed() < LIMIT, "{missing:?} not in {found:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// What goes wrong on a server without Valkey is in Health, and so is that the servers before it
/// could not start (#17579).
#[test]
fn health_says_what_goes_wrong_on_a_server_without_valkey() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let server = server(&services, "default", "all").await?;
        let (env, pool) = (&server.env, &server.datastores.postgres);
        for minutes in [3, 2, 1] {
            let started = Utc::now() - chrono::Duration::minutes(minutes);
            record_fatal_end_under(
                env,
                pool,
                &ProcessRegistryKeys::default(),
                None,
                ProcessIdentity::new("all", &env.app_version(), env, started),
                FatalEnd::FailedToStart,
                "The port 3002 is taken",
            )
            .await;
        }

        ou_app::record_this_process();
        let running = booted(&server).await?;
        let routes = running.router();
        everything_fails(&server).await?;
        let cookie = master_admin_cookie(pool, env).await?;
        let findings = [
            "on-call-pages-failing",
            "process-restarting-",
            "postgres-disk",
            "clickhouse-inserts-refused-243",
            "clickhouse-insert-backpressure",
            "telemetry-refused-buffer",
            "realtime-connection-errors",
        ];
        health_that_finds(&routes, &cookie, &findings).await?;
        server.gate.begin_shutdown();
        running.drain_background_tasks(Duration::from_secs(5)).await;
        Ok(())
    })
}

/// A server without Valkey says that it has none wherever Health shows Valkey, and checks none
/// (#17580).
#[test]
fn health_checks_no_valkey_on_a_server_without_one() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let server = server(&services, "default", "all").await?;
        ou_app::record_this_process();
        let (routes, _) = server.mount().await?;
        let cookie = master_admin_cookie(&server.datastores.postgres, &server.env).await?;
        let mut pages = Vec::new();
        for page in ["", "/versions", "/running-processes", "/logs"] {
            let path = format!("/api/admin/health{page}");
            let answer = get(&routes, &path, &[("cookie", &cookie)]).await?;
            assert_eq!(answer.status, StatusCode::OK, "{path}: {}", answer.body);
            pages.push(answer.json()?);
        }
        let [health, versions, processes, logs] = pages.as_slice() else {
            return Err("a page is missing".into());
        };

        let checks: Vec<&str> = [&health["checked"], &health["unchecked"]]
            .into_iter()
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(|check| check.as_str().or_else(|| check["check"].as_str()))
            .collect();
        assert!(checks.contains(&"postgres"), "{checks:?}");
        assert!(
            !checks.iter().any(|check| check.starts_with("valkey")),
            "{checks:?}"
        );
        assert_eq!(health["valkey"]["configured"], false);
        let datastores = versions["datastores"].to_string();
        assert!(datastores.contains("PostgreSQL"), "{datastores}");
        assert!(!datastores.contains("Valkey"), "{datastores}");
        assert_eq!(processes["valkey"], json!({ "configured": false }));
        assert_eq!(logs["redis"]["configured"], false);
        server.gate.begin_shutdown();
        server.drain_background_tasks(Duration::from_secs(5)).await;
        Ok(())
    })
}

/// What a probe says of itself as it checks in is in Health and on its page, and no check of
/// Health waits for a Valkey (#17581).
#[test]
fn what_a_probe_says_of_itself_is_known_without_valkey() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let server = server(&services, "default", "all").await?;
        ou_app::record_this_process();
        let (routes, _) = server.mount().await?;
        let key = Uuid::new_v4().to_string();
        let registration = json!({
            "registerProbeKey": REGISTER_PROBE_KEY,
            "probeKey": key,
            "probeName": "Probe 1",
        });
        let registered = post_json(&routes, "/probe-ingest/register", &registration, &[]).await?;
        let registered = registered.json()?;
        let probe = registered["_id"].as_str().ok_or("no probe")?;
        let check_in = json!({
            "probeId": probe,
            "probeKey": key,
            "diagnostics": {
                "instanceId": "copy-1",
                "hostname": "probe-1",
                "icmpCapable": false,
                "icmpError": "ping is not allowed in this container",
            },
            "recentProblems": {
                "instanceId": "copy-1",
                "hostname": "probe-1",
                "lines": [{
                    "time": Utc::now().to_rfc3339(),
                    "level": "ERROR",
                    "message": "OneUptime did not answer",
                }],
            },
        });
        let alive = post_json(&routes, "/probe-ingest/alive", &check_in, &[]).await?;
        assert_eq!(alive.status, StatusCode::OK, "{}", alive.body);

        let cookie = master_admin_cookie(&server.datastores.postgres, &server.env).await?;
        let cannot_ping = format!("probe-icmp-unavailable-{probe}");
        let health = health_that_finds(&routes, &cookie, &[&cannot_ping]).await?;
        let unchecked = health["unchecked"].to_string();
        assert!(!unchecked.contains("Valkey"), "{unchecked}");
        let page = format!("/api/probe/{probe}/global-recent-problems");
        let started = Instant::now();
        loop {
            let problems = get(&routes, &page, &[("cookie", &cookie)]).await?;
            assert_eq!(problems.status, StatusCode::OK, "{}", problems.body);
            if problems.body.contains("OneUptime did not answer") {
                break;
            }
            assert!(started.elapsed() < LIMIT, "{}", problems.body);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        server.gate.begin_shutdown();
        server.drain_background_tasks(Duration::from_secs(5)).await;
        Ok(())
    })
}

/// What a server without Valkey counted, and how its process ended, is known to the one that
/// starts next (#17579).
#[test]
fn what_a_server_counted_and_how_it_ended_is_known_to_the_next_one() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let first = server(&services, "default", "all").await?;
        ou_app::record_this_process();
        let running = booted(&first).await?;
        let ledger = DeliveryLedger::new(first.datastores.app_cache());
        ledger.write(&failed_page()).await?;
        let runs = process_registry::running().ok_or("it keeps no record of itself")?;
        first.gate.begin_shutdown();
        running.drain_background_tasks(Duration::from_secs(5)).await;
        drop(first);

        let next = server(&services, "default", "all").await?;
        let _routes = next.mount().await?;
        let cache = next.datastores.app_cache();
        let pages = DeliveryLedger::new(cache.clone())
            .read_last_hour(Utc::now())
            .await?;
        assert_eq!(pages.iter().map(|minute| minute.count).sum::<u64>(), 1);
        let keys = ProcessRegistryKeys::default();
        let ends = cache.list_range(&keys.boots, 0, -1).await?;
        let stopped = json!(runs.identity().boot_id);
        let is_known = ends
            .iter()
            .filter_map(|end| serde_json::from_str::<Value>(end).ok())
            .any(|end| end["event"] == "stopped" && end["bootId"] == stopped);
        assert!(is_known, "{ends:?}");
        next.gate.begin_shutdown();
        next.drain_background_tasks(Duration::from_secs(5)).await;
        Ok(())
    })
}

/// The text at `key`, or the only member of the set there, on `server`.
async fn held(server: &Composition, key: &str) -> TestResult<Option<String>> {
    let cache = server.datastores.app_cache();
    if key.starts_with(ERASED_SESSIONS_NAMESPACE) {
        return Ok(cache.set_members(key).await?.pop());
    }
    Ok(cache.get(key).await?)
}

/// Whatever a server without Valkey holds is there after an update or a restart. When it is killed,
/// what is written rarely is there all the same, and what is copied every few seconds too, but for
/// the last of them. The rest is lost then, and nothing that was written down earlier comes back
/// (#17582).
#[test]
fn what_a_server_without_valkey_holds_is_known_to_the_next_one() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let hour = Duration::from_secs(60 * 60);
        let kept = KEPT_IN_POSTGRES.iter().map(|start| format!("{start}-1"));
        let kept: Vec<String> = kept.collect();
        let copied: Vec<String> = copied_keys_start().map(|key| format!("{key}-1")).collect();
        let rest = "a-list-of-something".to_string();
        let write = async |server: &Composition, keys: &[String], value: &str| -> TestResult {
            let cache = server.datastores.app_cache();
            for key in keys {
                if key.starts_with(ERASED_SESSIONS_NAMESPACE) {
                    cache.set_add_with_expiry(key, value, hour).await?;
                } else {
                    cache.set(key, value.to_string(), hour).await?;
                }
            }
            Ok(())
        };
        let start = async || -> TestResult<Composition> {
            let server = server(&services, "default", "all").await?;
            let copy = server.datastores.cache_copy(&server.env);
            copy.ok_or("it keeps no copy")?.take_back().await;
            Ok(server)
        };

        let killed = start().await?;
        for keys in [&kept, &copied, &vec![rest.clone()]] {
            write(&killed, keys, "1").await?;
        }
        let copy = killed.datastores.cache_copy(&killed.env);
        copy.ok_or("it keeps no copy")?.write().await?;
        write(&killed, &copied[..1], "2").await?;
        drop(killed);

        let next = start().await?;
        for key in kept.iter().chain(&copied) {
            assert_eq!(held(&next, key).await?.as_deref(), Some("1"), "{key}");
        }
        assert_eq!(held(&next, &rest).await?, None, "nobody wrote it down");
        write(&next, std::slice::from_ref(&rest), "a secret").await?;
        let copy = next.datastores.cache_copy(&next.env);
        copy.ok_or("it keeps no copy")?.write_the_last().await;
        let written: Vec<String> = sqlx::query_scalar(r#"SELECT "value" FROM "ou_copied_values""#)
            .fetch_all(&next.datastores.postgres)
            .await?;
        assert_eq!(written.len(), copied.len() + 1, "one part for the rest");
        assert!(!written.iter().any(|value| value.contains("a secret")));
        drop(next);

        let after_it = start().await?;
        for key in kept.iter().chain(&copied) {
            assert_eq!(held(&after_it, key).await?.as_deref(), Some("1"), "{key}");
        }
        let restarted = held(&after_it, &rest).await?;
        assert_eq!(restarted.as_deref(), Some("a secret"));
        after_it.datastores.app_cache().delete(&rest).await?;
        drop(after_it);
        let after_that = start().await?;
        assert_eq!(held(&after_that, &rest).await?, None, "it was deleted");
        Ok(())
    })
}
