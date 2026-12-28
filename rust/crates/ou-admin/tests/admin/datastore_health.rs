//! OneUptime Health's checks of the datastores' health, of the clocks, of the
//! global Runners and of when OneUptime was not receiving, on a real
//! PostgreSQL, ClickHouse and Valkey: what they find is in the answer in the
//! catalogue's words, what could not be read is said, and the Receiving
//! card's route answers the record.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request};
use chrono::{DateTime, Duration, Utc};
use ou_admin::certificates::EncryptionSecrets;
use ou_admin::clickhouse_health::{read_clickhouse_health, CLICKHOUSE_HEALTH_CHECK};
use ou_admin::clock_skew::{read_clocks, CLOCKS_CHECK};
use ou_admin::health_findings::{InstallationHealthReport, PgInstallationHealthFindings};
use ou_admin::health_history::CheckCoverage;
use ou_admin::own_work::{GLOBAL_RUNNERS_CHECK, OWN_CHECKS_CHECK};
use ou_admin::postgres_health::{
    read_postgres_health, PostgresHealthSettings, PostgresVolume, PostgresVolumeSource,
    POSTGRES_HEALTH_CHECK,
};
use ou_admin::receiving_history::RECEIVING_CHECK;
use ou_admin::status_health::InstallationHealthLevel;
use ou_admin::valkey_health::{read_valkey_health, VALKEY_HEALTH_CHECK};
use ou_admin::{build_admin_router, AdminServices, AdminSettings, AdminState};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, UserSessionClaims};
use ou_cache::{CacheBackend, CacheStructures, ValkeyCacheBackend};
use ou_config::setup::InstallKind;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgPool};
use uuid::Uuid;

use crate::audit_coverage::{master_auth, req_json, state_with_pg};
use crate::support::{cluster_key_gate, seed_master_admin, send, TestResult};

async fn received(pool: &PgPool, from: DateTime<Utc>, to: DateTime<Utc>) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "InstanceReceivingPeriod" ("startedAt", "lastReceivingAt", "version")
           VALUES ($1, $2, 1)"#,
    )
    .bind(from)
    .bind(to)
    .execute(pool)
    .await?;
    Ok(())
}

fn ids(report: &InstallationHealthReport) -> Vec<&str> {
    report
        .findings
        .iter()
        .map(|finding| finding.id.as_str())
        .collect()
}

#[tokio::test]
async fn postgresql_the_clocks_and_the_receiving_record_are_checked() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();
    received(&pool, now - Duration::hours(6), now - Duration::hours(3)).await?;
    received(&pool, now - Duration::minutes(160), now).await?;
    sqlx::query(
        r#"INSERT INTO "InstanceIngestLossPeriod"
             ("startedAt", "lastLostAt", "lostBatches", "reasons", "version")
           VALUES ($1, $2, 4, '{"storage-refused": 4}'::jsonb, 1)"#,
    )
    .bind(now - Duration::hours(2))
    .bind(now - Duration::hours(1))
    .execute(&pool)
    .await?;

    // A volume far smaller than this PostgreSQL's databases: it is full.
    let evaluator = PgInstallationHealthFindings::new(pool.clone())
        .with_install_kind(InstallKind::Kubernetes)
        .with_postgres_health(PostgresHealthSettings {
            volume: Some(PostgresVolume {
                size_bytes: 1_000_000,
                source: PostgresVolumeSource::Chart,
            }),
            is_behind_pgbouncer: false,
            session: None,
        });
    let report = evaluator.evaluate_detailed().await;
    let found = |id: &str| {
        report
            .findings
            .iter()
            .find(|finding| finding.id == id)
            .ok_or_else(|| format!("{id} in {:?}", ids(&report)))
    };
    for check in [POSTGRES_HEALTH_CHECK, RECEIVING_CHECK, CLOCKS_CHECK] {
        assert!(
            report.checked.iter().any(|checked| checked == check),
            "{check}: {:?}",
            report.unchecked
        );
    }
    let disk = found("postgres-disk")?;
    assert_eq!(disk.level, InstallationHealthLevel::Fix);
    assert!(disk
        .fix_sentence
        .as_deref()
        .is_some_and(|fix| fix.starts_with("Raise postgresql.primary.persistence.size")));
    let outage = found("not-receiving")?;
    assert_eq!(outage.level, InstallationHealthLevel::Warn);
    assert!(
        outage.sentence.contains("for 20 minutes"),
        "{}",
        outage.sentence
    );
    let lost = found("telemetry-lost-storage-refused")?;
    assert_eq!(lost.level, InstallationHealthLevel::Warn);
    assert_eq!(lost.admin_path.as_deref(), Some("/admin/health/clickhouse"));
    assert!(!ids(&report).contains(&"clock-skew"), "{:?}", ids(&report));

    // Once a period is found no more, the checks that ran say it is gone.
    let coverage = CheckCoverage::of(&[], &report.checked, &[]);
    assert!(coverage.would_find("postgres-disk"));
    assert!(coverage.would_find("telemetry-lost"));
    assert!(coverage.would_find_key("unchecked-postgres-health"));
    assert!(!coverage.would_find_key("unchecked-processes"));

    // The Receiving card reads the same record.
    let master_id = seed_master_admin(&pool).await?;
    let auth = Arc::new(InMemoryAuthResolver::new("receiving-jwt-secret"));
    let jwt = auth.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.to_string(),
        session_id: Some("receiving-session".to_string()),
        is_master_admin: true,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;
    let router = build_admin_router(
        AdminState::new(
            pool.clone(),
            AdminSettings {
                host: "oneuptime.example.com".to_string(),
                encryption: EncryptionSecrets::new("an encryption secret", None),
            },
            AdminServices {
                cluster_key: cluster_key_gate(),
                rate_limit_store: None,
                client_ip: ou_security::ClientIpResolver::default(),
                installation_health: None,
            },
        )
        .with_auth_resolver(auth as Arc<dyn AuthResolver>),
    );
    let ask = |days: &str| {
        Request::get(format!("/api/admin/health/receiving{days}"))
            .header("authorization", format!("Bearer {jwt}"))
            .body(Body::empty())
    };
    let answer = send(&router, ask("?days=1")?).await?;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let history = answer.json()?;
    assert_eq!(history["checked"], true);
    assert_eq!(history["days"], 1);
    assert_eq!(history["outages"].as_array().map(Vec::len), Some(1));
    assert_eq!(history["outages"][0]["isOngoing"], false);
    assert_eq!(history["outages"][0]["durationMs"], 20 * 60 * 1000);
    assert_eq!(history["losses"][0]["lostBatches"], 4);
    assert_eq!(
        history["losses"][0]["reasons"],
        json!({ "storage-refused": 4 })
    );
    assert!(history["recordStartsAt"].is_string());
    assert_eq!(
        send(&router, ask("")?).await?.json()?["days"],
        7,
        "the card's days"
    );
    Ok(())
}

/// A PostgreSQL that does not answer is said with why, and the fix for that
/// on this install (#14399, Node's `DatastoreErrorReadings`): one that
/// refuses the connection, and OneUptime's pool full while it answers - the
/// check's own connection tells them apart from a ping that only waited.
#[tokio::test]
async fn why_postgresql_does_not_answer_is_said_with_its_fix() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let finding_of = |report: &InstallationHealthReport, id: &str| {
        report
            .findings
            .iter()
            .find(|finding| finding.id == id)
            .cloned()
            .ok_or_else(|| format!("{id} in {:?}", ids(report)))
    };

    // Nothing listens where OneUptime's pool connects.
    let closed = std::net::TcpListener::bind("127.0.0.1:0")?;
    let closed_port = closed.local_addr()?.port();
    drop(closed);
    let nowhere = PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect_lazy_with(
            PgConnectOptions::new()
                .host("127.0.0.1")
                .port(closed_port)
                .username("oneuptime")
                .database("oneuptime"),
        );
    let report = PgInstallationHealthFindings::new(nowhere)
        .with_install_kind(InstallKind::DockerCompose)
        .evaluate_detailed()
        .await;
    let refused = finding_of(&report, "postgres")?;
    assert_eq!(refused.level, InstallationHealthLevel::Fix);
    assert!(
        refused.sentence.starts_with(
            "PostgreSQL refused the connection: nothing listens at the address OneUptime connects to ("
        ),
        "{}",
        refused.sentence
    );
    assert_eq!(
        refused.fix_sentence.as_deref(),
        Some("Start PostgreSQL with npm start, which starts every OneUptime container that has stopped. If it runs elsewhere, set DATABASE_HOST, DATABASE_PORT in config.env to its address, then run npm start.")
    );

    // Every connection of the pool in use, while PostgreSQL answers.
    let full = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect_lazy_with((*pool.connect_options()).clone());
    let held = full.acquire().await?;
    let report = PgInstallationHealthFindings::new(full.clone())
        .with_install_kind(InstallKind::Kubernetes)
        .evaluate_detailed()
        .await;
    drop(held);
    let pool_full = finding_of(&report, "postgres")?;
    assert_eq!(
        pool_full.sentence,
        "OneUptime's pool is full while PostgreSQL answers: all 1 connections this process may open are in use, so its queries wait for one and fail."
    );
    assert!(
        pool_full
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("deployment.databaseMaxOpenConnections")),
        "{:?}",
        pool_full.fix_sentence
    );

    // With a connection free again, PostgreSQL answers its ping.
    let report = PgInstallationHealthFindings::new(full)
        .evaluate_detailed()
        .await;
    assert!(!ids(&report).contains(&"postgres"), "{:?}", ids(&report));
    Ok(())
}

#[tokio::test]
async fn the_sessions_that_hold_a_lock_or_vacuum_back_are_named() -> TestResult {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    sqlx::query(r#"CREATE TABLE "Waited" ("id" int PRIMARY KEY)"#)
        .execute(&pool)
        .await?;
    // A session that locks a table in a transaction it leaves open, and runs
    // a migration, as it holds one of its locks.
    let mut holder = sqlx::PgConnection::connect(db.url()).await?;
    sqlx::query("SET application_name = 'holds-the-lock'")
        .execute(&mut holder)
        .await?;
    sqlx::query("BEGIN").execute(&mut holder).await?;
    sqlx::query(r#"LOCK TABLE "Waited" IN ACCESS EXCLUSIVE MODE"#)
        .execute(&mut holder)
        .await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut holder)
        .await?;
    let settings = PostgresHealthSettings::default();
    let named = |snapshot: &ou_admin::postgres_health::PostgresHealthSnapshot| {
        snapshot
            .vacuum_holders
            .as_ref()
            .and_then(|holders| holders.oldest_transaction.clone())
    };
    let snapshot = read_postgres_health(&pool, &settings).await;
    assert!(snapshot.unread.is_empty(), "{:?}", snapshot.unread);
    let session = named(&snapshot).ok_or("the open transaction")?;
    assert_eq!(session.pid, pid);
    assert_eq!(session.application.as_deref(), Some("holds-the-lock"));
    assert!(!session.is_migration);
    assert!(session
        .transaction_seconds
        .is_some_and(|open| (0.0..60.0).contains(&open)));
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(ou_db_pg::SCHEMA_MIGRATION_ADVISORY_LOCK_ID)
        .execute(&mut holder)
        .await?;
    let migrating = named(&read_postgres_health(&pool, &settings).await).ok_or("still open")?;
    assert!(migrating.is_migration);

    // A query that has waited for that lock for a moment is not yet said.
    let waiting_pool = pool.clone();
    let waiting = tokio::spawn(async move {
        sqlx::query(r#"SELECT COUNT(*) FROM "Waited""#)
            .execute(&waiting_pool)
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let waits = read_postgres_health(&pool, &settings)
        .await
        .lock_waits
        .ok_or("the lock waits")?;
    assert_eq!((waits.waiting_long, waits.waiting_very_long), (0, 0));
    sqlx::query("ROLLBACK").execute(&mut holder).await?;
    waiting.await??;
    assert!(snapshot.backends.is_some_and(|backends| backends >= 1.0));
    assert!(snapshot
        .usable_connections
        .zip(snapshot.backends)
        .is_some_and(|(usable, backends)| usable >= backends));
    assert!(snapshot.transaction_id_age.is_some() && snapshot.multixact_id_age.is_some());
    // The install does not say how large the volume is: nothing is measured.
    assert_eq!(snapshot.databases_bytes, None);
    Ok(())
}

#[tokio::test]
async fn a_part_that_cannot_be_read_is_said_and_the_rest_is_judged() -> TestResult {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // A role that may not read the WAL: PostgreSQL refuses pg_ls_waldir().
    let role = format!("reader_{}", Uuid::new_v4().simple());
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"CREATE ROLE "{role}" LOGIN PASSWORD 'reads-health'"#
    )))
    .execute(&pool)
    .await?;
    let mut url = url::Url::parse(db.url())?;
    url.set_username(&role).map_err(|()| "a user name")?;
    url.set_password(Some("reads-health"))
        .map_err(|()| "a password")?;
    let read_as = async {
        let reader = PgPool::connect(url.as_str()).await?;
        let report = PgInstallationHealthFindings::new(reader.clone())
            .with_postgres_health(PostgresHealthSettings {
                volume: Some(PostgresVolume {
                    size_bytes: 1_000_000,
                    source: PostgresVolumeSource::External,
                }),
                is_behind_pgbouncer: false,
                session: None,
            })
            .evaluate_detailed()
            .await;
        reader.close().await;
        Ok::<_, sqlx::Error>(report)
    }
    .await;
    sqlx::query(sqlx::AssertSqlSafe(format!(r#"DROP ROLE "{role}""#)))
        .execute(&pool)
        .await?;
    let report = read_as?;
    let unchecked = report
        .unchecked
        .iter()
        .find(|entry| entry.check == POSTGRES_HEALTH_CHECK)
        .ok_or("PostgreSQL's health was not all read")?;
    assert!(
        unchecked.sentence.contains("the WAL: ") && unchecked.sentence.contains("pg_ls_waldir"),
        "{}",
        unchecked.sentence
    );
    // Said as a finding too, which the next check that reads it all closes.
    let said = report
        .findings
        .iter()
        .find(|finding| finding.id == "unchecked-postgres-health")
        .ok_or_else(|| format!("{:?}", ids(&report)))?;
    assert_eq!(said.level, InstallationHealthLevel::Warn);
    assert_eq!(said.title, "PostgreSQL health");
    assert_eq!(said.admin_path.as_deref(), Some("/admin/health/postgres"));
    assert!(said.fix.is_some());
    // What was read is judged.
    assert!(ids(&report).contains(&"postgres-disk"));
    // A role that may not read the tables: the record of receiving is said unread.
    assert!(ids(&report).contains(&"receiving-unchecked"));
    let answer = serde_json::to_string(&report.findings)?;
    assert!(!answer.contains("reads-health"));
    Ok(())
}

/// The test ClickHouse and Valkey; `None` to skip.
async fn datastores() -> Result<
    Option<(Arc<ClickHouseClient>, Arc<ValkeyCacheBackend>)>,
    Box<dyn std::error::Error + Send + Sync>,
> {
    let (Some(clickhouse), Some(valkey)) = (
        ou_testkit::service_url(ou_testkit::CLICKHOUSE_URL_VAR)?,
        ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)?,
    ) else {
        return Ok(None);
    };
    let url = url::Url::parse(&clickhouse)?;
    let mut base = url.clone();
    let _ = (base.set_username(""), base.set_password(None));
    let mut config = ClickHouseConfig::new(base.as_str().trim_end_matches('/'));
    config.database = "default".to_string();
    config.username = url.username().to_string();
    config.password = url.password().unwrap_or_default().to_string();
    Ok(Some((
        Arc::new(ClickHouseClient::new(config)?),
        Arc::new(ValkeyCacheBackend::connect(&valkey).await?),
    )))
}

/// ClickHouse's and Valkey's health read from the real ones: every query of
/// them runs, the clocks of all three are compared, and what Valkey's
/// counters grew by is kept in it for the next check.
#[tokio::test]
async fn clickhouse_and_valkey_are_read_whole_and_the_clocks_compared() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((clickhouse, valkey)) = datastores().await? else {
        return Ok(());
    };
    let snapshot = read_clickhouse_health(&clickhouse, "oneuptime", None).await;
    assert!(snapshot.unread.is_empty(), "{:?}", snapshot.unread);
    assert!(snapshot.failed_mutations.is_some());
    assert!(snapshot.replicas.is_some() && snapshot.distribution_queue.is_some());
    // A cluster that is not there: read on the replica asked alone.
    let alone = read_clickhouse_health(&clickhouse, "no-such-cluster", None).await;
    assert!(alone.unread.is_empty(), "{:?}", alone.unread);

    let clocks = read_clocks(
        Some(&pool),
        Some(&clickhouse),
        Some(valkey.as_ref() as &dyn CacheBackend),
    )
    .await;
    assert_eq!(clocks.len(), 3, "{clocks:?}");

    let key = format!("ou-admin-test:{}:valkey-readings", Uuid::new_v4());
    let (info, first) = read_valkey_health(&valkey, &key).await?;
    assert!(info.uptime_seconds.is_some() && info.used_memory.is_some_and(|used| used > 0));
    assert!(!info.run_id.is_empty() && !info.max_memory_policy.is_empty());
    assert_eq!(first, None, "nothing to measure from yet");
    let (_, window) = read_valkey_health(&valkey, &key).await?;
    assert!(window.is_some_and(|window| window.seconds < 60));

    let report = PgInstallationHealthFindings::new(pool)
        .with_clickhouse(clickhouse)
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
        .with_valkey_readings_key(&key)
        .evaluate_detailed()
        .await;
    for check in [
        CLICKHOUSE_HEALTH_CHECK,
        VALKEY_HEALTH_CHECK,
        CLOCKS_CHECK,
        OWN_CHECKS_CHECK,
        GLOBAL_RUNNERS_CHECK,
    ] {
        assert!(
            report.checked.iter().any(|checked| checked == check),
            "{check}: {:?}",
            report.unchecked
        );
    }
    valkey.delete(&key).await?;
    Ok(())
}

#[tokio::test]
async fn a_silent_global_runner_is_found_unless_its_products_are_off() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let runner = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "name", "slug", "key", "connectionStatus", "isGlobalRunner", "lastAlive")
           VALUES ($1, 1, 'eu-runner', $2, $3, 'connected', TRUE, $4)"#,
    )
    .bind(runner)
    .bind(format!("eu-runner-{}", runner.simple()))
    .bind(Uuid::new_v4().to_string())
    .bind(now - Duration::minutes(30))
    .execute(&pool)
    .await?;
    let silent = format!("global-runner-silent-{runner}");
    let report = PgInstallationHealthFindings::new(pool.clone())
        .evaluate_detailed()
        .await;
    let found = report
        .findings
        .iter()
        .find(|finding| finding.id == silent)
        .ok_or_else(|| format!("{:?}", ids(&report)))?;
    assert_eq!(found.level, InstallationHealthLevel::Fix);
    assert!(found
        .sentence
        .starts_with("eu-runner has not heartbeated since"));

    // OneUptime was down itself for all but the last minute of that time.
    received(&pool, now - Duration::hours(2), now - Duration::minutes(31)).await?;
    received(&pool, now - Duration::minutes(1), now).await?;
    let report = PgInstallationHealthFindings::new(pool.clone())
        .evaluate_detailed()
        .await;
    assert!(
        !ids(&report).contains(&silent.as_str()),
        "{:?}",
        ids(&report)
    );

    // It cannot be read when OneUptime was down, so nobody can say whether the Runner is silent.
    let rename = r#"ALTER TABLE "InstanceReceivingPeriod" RENAME TO "Away""#;
    sqlx::query(rename).execute(&pool).await?;
    let report = PgInstallationHealthFindings::new(pool.clone())
        .evaluate_detailed()
        .await;
    assert!(!ids(&report).contains(&silent.as_str()));
    let unread = format!("unchecked-{GLOBAL_RUNNERS_CHECK}");
    assert!(ids(&report).contains(&unread.as_str()), "{report:?}");
    let rename = r#"ALTER TABLE "Away" RENAME TO "InstanceReceivingPeriod""#;
    sqlx::query(rename).execute(&pool).await?;

    // Only the monitors are kept on, not Runbooks or Code: no work waits for it.
    sqlx::query(r#"DELETE FROM "InstanceReceivingPeriod""#)
        .execute(&pool)
        .await?;
    let off = PgInstallationHealthFindings::new(pool)
        .with_server_products("monitors")
        .evaluate_detailed()
        .await;
    assert!(!ids(&off).contains(&silent.as_str()), "{:?}", ids(&off));
    Ok(())
}

/// The server's processes are checked (#14998): a worker whose host restarted
/// three times in the last hour, each run killed without a word, is found
/// from what the processes wrote in Valkey, and the check is made. Without
/// Valkey, which each process reports to, it is not made. Keys of this
/// test's own, taken out after.
#[tokio::test]
async fn a_process_that_keeps_restarting_is_found_from_what_the_processes_wrote() -> TestResult {
    use ou_admin::process_health::PROCESSES_CHECK;
    use ou_admin::process_registry::{
        process_config, ProcessIdentity, ProcessRegistry, ProcessRegistryKeys,
    };

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let without = PgInstallationHealthFindings::new(pool.clone())
        .evaluate_detailed()
        .await;
    assert!(
        without
            .unchecked
            .iter()
            .any(|entry| entry.check == PROCESSES_CHECK),
        "{:?}",
        without.unchecked
    );

    let url = std::env::var("OU_TEST_VALKEY_URL").unwrap_or_default();
    if url.is_empty() {
        return Ok(());
    }
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let prefix = format!("ou-admin-test:{}", Uuid::new_v4());
    let keys = ProcessRegistryKeys {
        views: format!("{prefix}:process-registry:views"),
        boots: format!("{prefix}:process-registry:boots"),
    };
    let env = ou_config::EnvSource::from_pairs([("POD_NAME", "oneuptime-worker-1")]);
    let now = Utc::now();
    // Four boots of one worker: each of the first three was killed and
    // followed by the next on its host; the last one reports now.
    for minutes_ago in [40, 30, 20, 10] {
        let started = now - Duration::minutes(minutes_ago);
        let boot = ProcessRegistry::new(
            ProcessIdentity::new("worker", "18.8.0", &env, started),
            process_config(&env),
            Arc::clone(&valkey),
            keys.clone(),
        );
        boot.announce_start(started).await?;
        let last_report = if minutes_ago == 10 {
            now
        } else {
            started + Duration::minutes(5)
        };
        boot.report(last_report).await?;
    }

    let report = PgInstallationHealthFindings::new(pool.clone())
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
        .with_process_registry_keys(keys.clone())
        .evaluate_detailed()
        .await;
    // The Versions page names the run that is there, and none that ended.
    let master = seed_master_admin(&pool).await?;
    let (auth, authorization) = master_auth(master, None)?;
    let secrets = EncryptionSecrets::new("an encryption secret", None);
    let router = build_admin_router(
        state_with_pg(pool, secrets)
            .with_auth_resolver(auth)
            .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
            .with_process_registry_keys(keys.clone()),
    );
    let uri = "/api/admin/health/versions";
    let headers = [("authorization", authorization.as_str())];
    let (_, versions) = req_json(&router, Method::GET, uri, &headers, None).await?;
    valkey.delete(&keys.views).await?;
    valkey.delete(&keys.boots).await?;
    assert!(
        report
            .checked
            .iter()
            .any(|checked| checked == PROCESSES_CHECK),
        "{:?}",
        report.unchecked
    );
    let restarting = report
        .findings
        .iter()
        .find(|finding| finding.id == "process-restarting-worker-oneuptime-worker-1")
        .ok_or_else(|| format!("the restarts: {:?}", ids(&report)))?;
    assert_eq!(restarting.level, InstallationHealthLevel::Warn);
    assert_eq!(
        restarting.sentence,
        "The worker process on oneuptime-worker-1 restarted 3 times in the last hour. Its last run ended without a clean shutdown."
    );
    let [worker] = versions["processes"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    else {
        return Err(format!("one process: {versions}").into());
    };
    let named = ["role", "hostname", "version"].map(|key| &worker[key]);
    assert_eq!(named, ["worker", "oneuptime-worker-1", "18.8.0"]);
    let started = worker["startedAt"].as_str().ok_or("since when")?;
    assert_eq!(
        DateTime::parse_from_rfc3339(started)?.timestamp_millis(),
        (now - Duration::minutes(10)).timestamp_millis()
    );
    Ok(())
}

/// The Enterprise license is checked (#14998): one in its grace period is
/// something to fix, saying how long is left, from what the Enterprise module
/// holds; on the Community Edition, with no license to judge, the check is
/// made and says nothing.
#[tokio::test]
async fn the_enterprise_license_in_its_grace_period_is_to_fix() -> TestResult {
    use ou_admin::enterprise_license::{
        EnterpriseLicenseFacts, LicenseSource, ENTERPRISE_LICENSE_CHECK,
    };

    #[derive(Debug)]
    struct InGrace;

    #[async_trait::async_trait]
    impl LicenseSource for InGrace {
        async fn license(&self) -> Option<EnterpriseLicenseFacts> {
            Some(EnterpriseLicenseFacts {
                status: "grace".to_string(),
                expires_at: Some(Utc::now() - Duration::days(2)),
                grace_ends_at: Some(Utc::now() + Duration::hours(80)),
                ..EnterpriseLicenseFacts::default()
            })
        }
    }

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let community = PgInstallationHealthFindings::new(pool.clone())
        .evaluate_detailed()
        .await;
    assert!(
        community
            .checked
            .iter()
            .any(|checked| checked == ENTERPRISE_LICENSE_CHECK),
        "{:?}",
        community.unchecked
    );
    assert!(!ids(&community).contains(&"enterprise-license-expiring"));

    let report = PgInstallationHealthFindings::new(pool)
        .with_license_source(Some(Arc::new(InGrace)))
        .evaluate_detailed()
        .await;
    let license = report
        .findings
        .iter()
        .find(|finding| finding.id == "enterprise-license-expiring")
        .ok_or_else(|| format!("the license: {:?}", ids(&report)))?;
    assert_eq!(license.level, InstallationHealthLevel::Fix);
    assert_eq!(
        license.sentence,
        "The OneUptime Enterprise license is in its grace period and expires in 3 days."
    );
    assert_eq!(
        license.admin_path.as_deref(),
        Some("/admin/settings/license")
    );
    Ok(())
}

/// On-call pages that fail are found from what each process counted in
/// Valkey (#14998, the Node release's `notificationDeliveryFindings`): six
/// of seven pages of the last hour failed, which is something to fix. Keys
/// of this test's own, taken out after.
#[tokio::test]
async fn on_call_pages_that_fail_are_found_from_their_counts() -> TestResult {
    use ou_admin::delivery_ledger::{
        DeliveryChannel, DeliveryConfig, DeliveryLedger, DeliveryOutcome, LedgerKey, LedgerRecord,
        NOTIFICATION_DELIVERY_CHECK,
    };

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let url = std::env::var("OU_TEST_VALKEY_URL").unwrap_or_default();
    if url.is_empty() {
        return Ok(());
    }
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let prefix = format!("ou-admin-test:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
    let failed = LedgerKey {
        channel: DeliveryChannel::Sms,
        config: DeliveryConfig::Server,
        is_on_call_page: true,
        outcome: DeliveryOutcome::Failed,
        reason: String::new(),
    };
    let now = |key: &LedgerKey| LedgerRecord {
        key: key.clone(),
        project_id: None,
        at: Some(Utc::now()),
    };
    for _ in 0..6 {
        ledger.write(&now(&failed)).await?;
    }
    ledger
        .write(&now(&LedgerKey {
            outcome: DeliveryOutcome::Sent,
            ..failed.clone()
        }))
        .await?;

    let report = PgInstallationHealthFindings::new(pool)
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
        .with_delivery_ledger_prefix(&prefix)
        .evaluate_detailed()
        .await;
    let hour_ms = Utc::now().timestamp_millis().div_euclid(3_600_000) * 3_600_000;
    for hour in [hour_ms - 3_600_000, hour_ms] {
        valkey
            .delete(&format!("{prefix}notification-delivery-minutes:{hour}"))
            .await?;
        valkey
            .delete(&format!("{prefix}notification-delivery-hours:{hour}"))
            .await?;
    }
    assert!(
        report
            .checked
            .iter()
            .any(|checked| checked == NOTIFICATION_DELIVERY_CHECK),
        "{:?}",
        report.unchecked
    );
    let pages = report
        .findings
        .iter()
        .find(|finding| finding.id == "on-call-pages-failing")
        .ok_or_else(|| format!("the pages: {:?}", ids(&report)))?;
    assert_eq!(pages.level, InstallationHealthLevel::Fix);
    assert_eq!(
        pages.sentence,
        "6 on-call pages failed to deliver in the last hour: SMS: no error code (6)."
    );
    Ok(())
}

/// A policy run that did not start is found from its count for an hour (#18153), and the server's
/// own emails that bounced and were marked as spam for a day. What a project's own mail server
/// sent is not judged.
#[tokio::test]
async fn policy_runs_that_did_not_start_and_emails_that_bounce_are_found() -> TestResult {
    use ou_admin::delivery_ledger::{
        DeliveryChannel, DeliveryConfig, DeliveryLedger, DeliveryOutcome, LedgerKey, LedgerRecord,
    };
    use ou_cache::LocalCacheBackend;

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(100));
    let ledger = DeliveryLedger::new(Arc::clone(&cache));
    let count = async |key: LedgerKey, minutes_ago: i64, times: u32| {
        for _ in 0..times {
            let record = LedgerRecord {
                key: key.clone(),
                project_id: None,
                at: Some(Utc::now() - Duration::minutes(minutes_ago)),
            };
            ledger.write(&record).await?;
        }
        TestResult::Ok(())
    };
    let run = LedgerKey {
        channel: DeliveryChannel::OnCallPolicy,
        config: DeliveryConfig::Server,
        is_on_call_page: true,
        outcome: DeliveryOutcome::NotStarted,
        reason: String::new(),
    };
    let email = |config, outcome| LedgerKey {
        channel: DeliveryChannel::Email,
        config,
        is_on_call_page: false,
        outcome,
        reason: String::new(),
    };
    let (server, project) = (DeliveryConfig::Server, DeliveryConfig::Project);
    count(run.clone(), 62, 1).await?;
    count(email(server, DeliveryOutcome::Sent), 180, 50).await?;
    count(email(server, DeliveryOutcome::Undelivered), 120, 4).await?;
    count(email(project, DeliveryOutcome::Sent), 180, 10).await?;
    count(email(project, DeliveryOutcome::Undelivered), 120, 9).await?;

    let found = async || {
        let report = PgInstallationHealthFindings::new(pool.clone())
            .with_cache(Arc::clone(&cache))
            .evaluate_detailed()
            .await;
        let of_delivery = report.findings.into_iter().filter(|finding| {
            finding.id.starts_with("email-") || finding.id.starts_with("on-call-")
        });
        of_delivery
            .map(|finding| (finding.level, finding.sentence))
            .collect::<Vec<_>>()
    };
    assert_eq!(found().await, Vec::new());

    count(run, 0, 1).await?;
    count(email(server, DeliveryOutcome::Undelivered), 0, 1).await?;
    count(email(server, DeliveryOutcome::Complained), 0, 1).await?;
    assert_eq!(
        found().await,
        [
            (
                InstallationHealthLevel::Fix,
                "Recipients marked 1 email as spam in the last 24 hours, 2% of the 50 emails the server sent. Mail services review an account whose complaint rate passes 0.1%.".to_string(),
            ),
            (
                InstallationHealthLevel::Fix,
                "5 emails bounced for good in the last 24 hours, 10% of the 50 emails the server sent. Mail services review an account whose bounce rate reaches 5%.".to_string(),
            ),
            (
                InstallationHealthLevel::Warn,
                "1 on-call policy run did not start in the last hour, and paged nobody.".to_string(),
            ),
        ]
    );
    Ok(())
}

/// A global probe's copies in trouble are found from what they reported
/// (#14998, the Node release's `probeFleetFindings`): one copy stalls and
/// its clock is six minutes ahead. A custom probe's copies, and a global
/// probe's not connected, are not read. Keys of this test's own, taken out
/// after.
#[tokio::test]
async fn a_global_probe_s_copies_in_trouble_are_found_from_their_reports() -> TestResult {
    use ou_admin::probe_fleet::PROBE_FLEET_CHECK;

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let url = std::env::var("OU_TEST_VALKEY_URL").unwrap_or_default();
    if url.is_empty() {
        return Ok(());
    }
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let (global, custom, gone) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "createdAt", "updatedAt", "version", "key", "name", "slug",
                                "probeVersion", "isGlobalProbe", "connectionStatus", "lastAlive")
           VALUES ($1, NOW(), NOW(), 1, 'k1', 'US-East', 'us-east', '18.7.0', TRUE, 'connected', NOW()),
                  ($2, NOW(), NOW(), 1, 'k2', 'Own', 'own', '18.7.0', FALSE, 'connected', NOW()),
                  ($3, NOW(), NOW(), 1, 'k3', 'Gone', 'gone', '18.7.0', TRUE, 'disconnected', NOW())"#,
    )
    .bind(global)
    .bind(custom)
    .bind(gone)
    .execute(&pool)
    .await?;
    let now = Utc::now();
    let stalled = json!({
        "instanceId": "copy-1",
        "hostname": "us-east-7f9c",
        "reportedAt": (now + chrono::Duration::minutes(6)).to_rfc3339(),
        "receivedAt": now.to_rfc3339(),
        "clockSkewMs": -360_000,
        "monitoringWorkers": 5,
        "monitorFetchLimit": 50,
        "eventLoopMaxDriftMs": 4200,
    })
    .to_string();
    let keys: Vec<String> = [global, custom, gone]
        .iter()
        .map(|id| format!("probe-replica-diagnostics:{id}"))
        .collect();
    for key in &keys {
        valkey
            .hash_set_with_expiry(key, "copy-1", &stalled, std::time::Duration::from_secs(300))
            .await?;
    }

    let report = PgInstallationHealthFindings::new(pool)
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
        .evaluate_detailed()
        .await;
    for key in &keys {
        valkey.delete(key).await?;
    }
    assert!(
        report
            .checked
            .iter()
            .any(|checked| checked == PROBE_FLEET_CHECK),
        "{:?}",
        report.unchecked
    );
    let probe_findings: Vec<&str> = report
        .findings
        .iter()
        .map(|finding| finding.id.as_str())
        .filter(|id| id.starts_with("probe-"))
        .collect();
    // Worst first: the clock to fix before the stalls worth a look.
    assert_eq!(
        probe_findings,
        [
            format!("probe-clock-skew-{global}"),
            format!("probe-replica-degraded-stalls-{global}"),
        ]
    );
    let clock = report
        .findings
        .iter()
        .find(|finding| finding.id.starts_with("probe-clock-skew"))
        .ok_or("no clock finding")?;
    assert_eq!(clock.level, InstallationHealthLevel::Fix);
    assert_eq!(
        clock.sentence,
        "Probe US-East's clock is 6 minutes ahead of OneUptime's. One-time codes it makes for monitors that sign in with them can fail, and the times it stamps on its checks are off by as much."
    );
    Ok(())
}

/// Several people signing in from one private address are found from their
/// sessions (#14998, the Node release's `SharedVisitorAddresses`): three of
/// them at 172.18.0.1, two at a public address (an office), and one alone at
/// a private one, in the last 30 days, and some at 172.18.0.1 before then.
#[tokio::test]
async fn many_people_at_one_private_address_are_found_from_their_sessions() -> TestResult {
    use ou_admin::shared_visitor_addresses::SHARED_VISITOR_ADDRESSES_CHECK;

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let people: Vec<Uuid> = (0..6).map(|_| Uuid::new_v4()).collect();
    for (at, person) in people.iter().enumerate() {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "createdAt", "updatedAt", "version", "email", "slug", "isMasterAdmin")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, false)"#,
        )
        .bind(person)
        .bind(format!("person-{at}@example.com"))
        .bind(format!("person-{at}"))
        .execute(&pool)
        .await?;
    }
    let sessions = [
        (0, "172.18.0.1", 1),
        (0, "172.18.0.1", 2),
        (1, "172.18.0.1", 3),
        (2, "172.18.0.1", 4),
        (3, "203.0.113.7", 1),
        (4, "203.0.113.7", 2),
        (5, "10.0.0.9", 1),
        // Before the window: not counted.
        (3, "10.0.0.9", 40),
        (4, "10.0.0.9", 41),
    ];
    for (person, address, days_ago) in sessions {
        sqlx::query(
            r#"INSERT INTO "UserSession" (version, "userId", "refreshToken", "refreshTokenExpiresAt",
                                          "ipAddress", "createdAt", "lastActiveAt")
               VALUES (1, $1, $2, NOW() + INTERVAL '10 days', $3,
                       NOW() - make_interval(days => $4), NOW() - make_interval(days => $4))"#,
        )
        .bind(people[person])
        .bind(Uuid::new_v4().to_string())
        .bind(address)
        .bind(days_ago)
        .execute(&pool)
        .await?;
    }

    let report = PgInstallationHealthFindings::new(pool)
        .with_install_kind(InstallKind::DockerCompose)
        .evaluate_detailed()
        .await;
    assert!(
        report
            .checked
            .iter()
            .any(|checked| checked == SHARED_VISITOR_ADDRESSES_CHECK),
        "{:?}",
        report.unchecked
    );
    let shared: Vec<&str> = report
        .findings
        .iter()
        .filter(|finding| finding.id == "shared-visitor-addresses")
        .map(|finding| finding.sentence.as_str())
        .collect();
    assert_eq!(
        shared,
        ["Multiple users are signing in from the same private proxy address (172.18.0.1), which breaks per-client rate limits and IP allowlists."]
    );
    Ok(())
}

/// A custom channel whose pages fail is found from its stored health
/// (#14998, the Node release's `customChannelFindings`): one that pages
/// everyone is to fix. One turned off, and one whose pages get through, say
/// nothing. While custom channels are not active - on the Community Edition,
/// or under a license that leaves them out - nothing is sent to them, and
/// nothing is said of them (#15174).
#[tokio::test]
async fn a_custom_channel_whose_pages_fail_is_found_from_its_health() -> TestResult {
    use ou_admin::custom_channels::CUSTOM_CHANNELS_CHECK;
    use ou_db_pg::enterprise_features::EnterpriseFeatures;

    #[derive(Debug)]
    struct CustomChannelsActive;

    impl EnterpriseFeatures for CustomChannelsActive {
        fn is_feature_active(&self, feature: &str) -> bool {
            feature == "custom-notification-channels"
        }
    }

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let failing = json!({
        "lastSucceededAt": "2026-12-17T09:00:00.000Z",
        "failingSince": "2026-12-17T10:00:00.000Z",
        "lastFailure": "an HTTP error",
        "failure": "http-status",
        "statusCode": 503,
    });
    let working = json!({"lastSucceededAt": "2026-12-17T09:00:00.000Z"});
    let everyone = Uuid::new_v4();
    for (id, name, enabled, health) in [
        (everyone, "Everyone's app", true, &failing),
        (Uuid::new_v4(), "Turned off", false, &failing),
        (Uuid::new_v4(), "Fine", true, &working),
    ] {
        sqlx::query(
            r#"INSERT INTO "CustomNotificationChannel"
                 ("_id", "version", "name", "webhookUrl", "secret", "isEnabled", "deliveryHealth")
               VALUES ($1, 1, $2, 'https://hooks.example.com/page', 's', $3, $4)"#,
        )
        .bind(id)
        .bind(name)
        .bind(enabled)
        .bind(health)
        .execute(&pool)
        .await?;
    }

    let channel_findings =
        |report: &InstallationHealthReport| -> Vec<(String, InstallationHealthLevel)> {
            assert!(
                report
                    .checked
                    .iter()
                    .any(|checked| checked == CUSTOM_CHANNELS_CHECK),
                "{:?}",
                report.unchecked
            );
            report
                .findings
                .iter()
                .filter(|finding| finding.id.starts_with("custom-channel-failing"))
                .map(|finding| (finding.id.clone(), finding.level))
                .collect()
        };

    // Not active: the check runs, and says nothing of the channels.
    let inactive = PgInstallationHealthFindings::new(pool.clone())
        .evaluate_detailed()
        .await;
    assert!(channel_findings(&inactive).is_empty());

    let report = PgInstallationHealthFindings::new(pool)
        .with_enterprise_features(Arc::new(CustomChannelsActive))
        .evaluate_detailed()
        .await;
    let id = format!("custom-channel-failing-{everyone}");
    assert_eq!(
        channel_findings(&report),
        [(id, InstallationHealthLevel::Fix)]
    );
    Ok(())
}

/// The server's WhatsApp failing is found from where its reader says it
/// stands (#14998, the Node release's `extendedSendingChannelFindings`):
/// worth a look, since when it fails. Without a reader the check is not made.
#[tokio::test]
async fn the_server_s_whatsapp_failing_is_found_from_where_it_stands() -> TestResult {
    use ou_admin::extended_channels::{
        ExtendedChannelFacts, ExtendedChannelSource, EXTENDED_SENDING_CHANNELS_CHECK,
    };

    #[derive(Debug)]
    struct WhatsAppFailing;

    #[async_trait::async_trait]
    impl ExtendedChannelSource for WhatsAppFailing {
        async fn channels(&self) -> Result<Vec<ExtendedChannelFacts>, String> {
            Ok(vec![
                ExtendedChannelFacts {
                    channel: "whatsapp".to_string(),
                    is_failing: true,
                    last_failure: Some("Meta answered 401: invalid token.".to_string()),
                    failing_since: DateTime::parse_from_rfc3339("2026-12-17T09:00:00Z")
                        .ok()
                        .map(|at| at.with_timezone(&Utc)),
                    credentials_refused_at: None,
                },
                ExtendedChannelFacts {
                    channel: "telegram".to_string(),
                    is_failing: false,
                    last_failure: None,
                    failing_since: None,
                    credentials_refused_at: None,
                },
            ])
        }
    }

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let without = PgInstallationHealthFindings::new(pool.clone())
        .evaluate_detailed()
        .await;
    assert!(!without
        .checked
        .iter()
        .any(|checked| checked == EXTENDED_SENDING_CHANNELS_CHECK));

    let report = PgInstallationHealthFindings::new(pool)
        .with_extended_channel_source(Some(Arc::new(WhatsAppFailing)))
        .evaluate_detailed()
        .await;
    assert!(
        report
            .checked
            .iter()
            .any(|checked| checked == EXTENDED_SENDING_CHANNELS_CHECK),
        "{:?}",
        report.unchecked
    );
    let whatsapp = report
        .findings
        .iter()
        .find(|finding| finding.id == "extended-sending-channel-failing-whatsapp")
        .ok_or_else(|| format!("the channels: {:?}", ids(&report)))?;
    assert_eq!(whatsapp.level, InstallationHealthLevel::Warn);
    assert_eq!(
        whatsapp.sentence,
        "WhatsApp notifications have been failing since 2026-12-17 09:00 UTC: Meta answered 401: invalid token."
    );
    assert!(!ids(&report).contains(&"extended-sending-channel-failing-telegram"));
    Ok(())
}

/// The server's Microsoft Teams app with an expired client secret is found
/// from where its reader says the apps stand (#14707, the Node release's
/// `workspaceAppFindings`): worth a look, in the problem's words, under a
/// check of their own. Without a reader the check is not made, and a reader
/// that fails says so.
#[tokio::test]
async fn the_server_s_teams_app_with_an_expired_secret_is_found_from_where_it_stands() -> TestResult
{
    use ou_admin::workspace_apps::{
        WorkspaceAppFailureFact, WorkspaceAppSource, WORKSPACE_APPS_CHECK,
    };

    #[derive(Debug)]
    struct TeamsSecretExpired;

    #[async_trait::async_trait]
    impl WorkspaceAppSource for TeamsSecretExpired {
        async fn failures(&self) -> Result<Vec<WorkspaceAppFailureFact>, String> {
            Ok(vec![WorkspaceAppFailureFact {
                app: "microsoft-teams".to_string(),
                problem: "secret-expired".to_string(),
                since: DateTime::parse_from_rfc3339("2026-12-17T09:00:00Z")
                    .ok()
                    .map(|at| at.with_timezone(&Utc)),
                code: Some("AADSTS7000222".to_string()),
                error: Some(
                    "AADSTS7000222: The provided client secret keys are expired.".to_string(),
                ),
                setting: None,
                app_id: None,
            }])
        }
    }

    #[derive(Debug)]
    struct Unreadable;

    #[async_trait::async_trait]
    impl WorkspaceAppSource for Unreadable {
        async fn failures(&self) -> Result<Vec<WorkspaceAppFailureFact>, String> {
            Err("relation \"GlobalConfig\" is gone".to_string())
        }
    }

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let without = PgInstallationHealthFindings::new(pool.clone())
        .evaluate_detailed()
        .await;
    assert!(!without
        .checked
        .iter()
        .any(|checked| checked == WORKSPACE_APPS_CHECK));

    let report = PgInstallationHealthFindings::new(pool.clone())
        .with_workspace_app_source(Some(Arc::new(TeamsSecretExpired)))
        .evaluate_detailed()
        .await;
    assert!(
        report
            .checked
            .iter()
            .any(|checked| checked == WORKSPACE_APPS_CHECK),
        "{:?}",
        report.unchecked
    );
    let teams = report
        .findings
        .iter()
        .find(|finding| finding.id == "workspace-app-failing-microsoft-teams-secret-expired")
        .ok_or_else(|| format!("the findings: {:?}", ids(&report)))?;
    assert_eq!(teams.level, InstallationHealthLevel::Warn);
    assert_eq!(teams.title, "Microsoft Teams");
    assert_eq!(
        teams.sentence,
        "The Microsoft Teams app's client secret has expired: Microsoft Entra ID has refused it since 2026-12-17 09:00 UTC (AADSTS7000222), so OneUptime cannot post to Microsoft Teams in any project."
    );

    let failed = PgInstallationHealthFindings::new(pool)
        .with_workspace_app_source(Some(Arc::new(Unreadable)))
        .evaluate_detailed()
        .await;
    assert!(!failed
        .checked
        .iter()
        .any(|checked| checked == WORKSPACE_APPS_CHECK));
    assert!(
        ids(&failed).contains(&"unchecked-workspace-apps"),
        "{:?}",
        ids(&failed)
    );
    Ok(())
}

/// An App replica that answers most probe requests for work busy is found
/// from the view it writes to the cache (#14998, the Node release's
/// `probeWorkFindings`): something to fix, naming it, under the global
/// probes. One whose episode is over, or a view written by a replica that
/// stopped, says nothing.
#[tokio::test]
async fn an_app_replica_refusing_probe_work_is_found_from_its_view() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now().timestamp_millis();
    let view = |replica: &str, at: i64, is_refusing_now: bool| {
        json!({
            "replica": replica,
            "at": at,
            "windowSeconds": 60,
            "lanes": {},
            "dispatchLagSeconds": { "count": 0 },
            "monitorTestWaitSeconds": { "count": 0 },
            "refusalEpisodes": [{
                "lane": "work",
                "since": now - 20 * 60_000,
                "lastRefusingAt": now - 60_000,
                "isRefusingNow": is_refusing_now,
                "asked": 120,
                "refused": 110,
                "probes": 6,
            }],
        })
        .to_string()
    };
    let key = format!("probe-scheduling-metrics-test-{}", Uuid::new_v4().simple());
    let cache: Arc<dyn CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(100));
    for (replica, at, is_refusing_now) in [
        ("app-1", now - 5_000, true),
        ("app-2", now - 5_000, false),
        // Written by a replica that stopped a minute ago.
        ("app-3", now - 60_000, true),
    ] {
        let view = view(replica, at, is_refusing_now);
        cache
            .hash_set_with_expiry(&key, replica, &view, std::time::Duration::from_secs(60))
            .await?;
    }

    let report = PgInstallationHealthFindings::new(pool)
        .with_cache(Arc::clone(&cache))
        .with_probe_scheduling_key(&key)
        .evaluate_detailed()
        .await;
    let refused = report
        .findings
        .iter()
        .find(|finding| finding.id == "probe-work-refused")
        .ok_or_else(|| format!("the findings: {:?}", ids(&report)))?;
    assert_eq!(refused.level, InstallationHealthLevel::Fix);
    assert_eq!(
        refused.values.get("replicas").map(String::as_str),
        Some("app-1")
    );
    assert!(
        refused.sentence.contains("refused 6 probes their work"),
        "{}",
        refused.sentence
    );
    assert!(report.checked.iter().any(|check| check == "global-probes"));
    Ok(())
}

/// Twilio's callbacks refused are found from what the App servers counted
/// in the cache, and callbacks not arriving from the SMS still waiting for
/// theirs (#14998, the Node release's `twilioCallbackFindings`): a keypad
/// press refused an hour ago is to fix, and ten SMS sent since and left at
/// Sending, with nothing arriving after them, are Twilio not reaching this
/// server.
#[tokio::test]
async fn twilio_callbacks_refused_and_not_arriving_are_found() -> TestResult {
    use ou_admin::twilio_callbacks::TWILIO_CALLBACKS_CHECK;
    use ou_cache::LocalCacheBackend;

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let cache = Arc::new(LocalCacheBackend::new(1000));
    let hour = now.timestamp().div_euclid(3600);
    cache
        .set(
            &format!("twilio-callbacks-refusals-keypad-{hour}"),
            "2".to_string(),
            std::time::Duration::from_secs(3600),
        )
        .await?;
    cache
        .set(
            "twilio-callbacks-last-refusal-keypad",
            json!({"at": (now - Duration::minutes(60)).timestamp_millis(), "reason": "The signature did not match."}).to_string(),
            std::time::Duration::from_secs(3600),
        )
        .await?;
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, NOW(), NOW(), 1, 'Paging', 'paging')"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    for minutes_ago in 40..50 {
        sqlx::query(
            r#"INSERT INTO "SmsLog" ("_id", "createdAt", "updatedAt", "version", "projectId",
                                     "toNumber", "status", "statusCallbackToken")
               VALUES ($1, NOW() - make_interval(mins => $2), NOW(), 1, $3,
                       '+15550001111', 'Sending', 'token')"#,
        )
        .bind(Uuid::new_v4())
        .bind(minutes_ago)
        .bind(project)
        .execute(&pool)
        .await?;
    }

    let report = PgInstallationHealthFindings::new(pool)
        .with_cache(cache as Arc<dyn CacheBackend>)
        .evaluate_detailed()
        .await;
    assert!(
        report
            .checked
            .iter()
            .any(|checked| checked == TWILIO_CALLBACKS_CHECK),
        "{:?}",
        report.unchecked
    );
    let twilio: Vec<(&str, InstallationHealthLevel)> = report
        .findings
        .iter()
        .filter(|finding| finding.id.starts_with("twilio-callbacks"))
        .map(|finding| (finding.id.as_str(), finding.level))
        .collect();
    assert_eq!(
        twilio,
        [
            (
                "twilio-callbacks-refused-keypad",
                InstallationHealthLevel::Fix
            ),
            (
                "twilio-callbacks-not-reaching",
                InstallationHealthLevel::Warn
            ),
        ]
    );
    Ok(())
}

/// What the last Network check found is said on OneUptime Health too
/// (#14998, the Node release's `networkFindings`, #12778): read from where
/// the check kept it - Valkey, and this process - beside the checks.
#[tokio::test]
async fn the_hosts_the_last_network_check_could_not_reach_are_findings() -> TestResult {
    use ou_admin::network_check::{
        NetworkCheckHostResult, NetworkCheckOutcome, NetworkCheckResult, NetworkCheckService,
        NetworkCheckStore, NetworkCheckTarget,
    };

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cache: Arc<dyn CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(100));
    let store = NetworkCheckStore::new(Some(Arc::clone(&cache)))
        .with_key(&format!("ou-admin-test:{}:network-check", Uuid::new_v4()));
    let without = PgInstallationHealthFindings::new(pool.clone())
        .with_network_check_store(store.clone())
        .evaluate_detailed()
        .await;
    assert!(!ids(&without).iter().any(|id| id.starts_with("network-")));

    store
        .run(async {
            NetworkCheckResult {
                checked_at: Utc::now().to_rfc3339(),
                resolvers: vec!["10.0.0.2".to_string()],
                hosts: vec![NetworkCheckHostResult {
                    target: NetworkCheckTarget {
                        service: NetworkCheckService::Slack,
                        host: "slack.com".to_string(),
                        port: 443,
                        is_tls: true,
                        uses_proxy: false,
                    },
                    outcome: NetworkCheckOutcome::DnsFailed,
                    via: None,
                    latency_ms: None,
                    addresses: Vec::new(),
                    issuer: None,
                    error: Some("ENOTFOUND".to_string()),
                }],
            }
        })
        .await;
    let report = PgInstallationHealthFindings::new(pool)
        .with_network_check_store(store)
        .evaluate_detailed()
        .await;
    let dns = report
        .findings
        .iter()
        .find(|finding| finding.id == "network-dns-failed")
        .ok_or_else(|| format!("the name that did not resolve: {:?}", ids(&report)))?;
    assert_eq!(dns.level, InstallationHealthLevel::Warn);
    assert_eq!(
        dns.sentence,
        "The DNS servers this server uses (10.0.0.2) gave no address for slack.com, so OneUptime cannot connect there."
    );
    Ok(())
}

/// The server setup checklist's open steps are found from its answer
/// (#14998, the Node release's `setupFindings`): a required step that is
/// open is something to fix, a recommended one worth a look, in the
/// checklist's words, and the master admins a password alone signs in are
/// named. What a provider said reaches the finding scrubbed. A checklist
/// whose facts could not all be read leaves the check said as not all made,
/// with its findings; a reader that fails says so, and without a reader the
/// check is not made. `npm run finish-setup` reads a checked `server-setup`
/// as "the checklist was read".
#[tokio::test]
async fn the_server_setup_checklists_open_steps_are_found_from_its_answer() -> TestResult {
    use ou_admin::server_setup::{ServerSetupSource, MASTER_ADMIN_WITHOUT_2FA, SERVER_SETUP_CHECK};

    #[derive(Debug)]
    struct Checklist(serde_json::Value);

    #[async_trait::async_trait]
    impl ServerSetupSource for Checklist {
        async fn checklist(&self) -> Result<serde_json::Value, String> {
            Ok(self.0.clone())
        }
    }

    #[derive(Debug)]
    struct Unreadable;

    #[async_trait::async_trait]
    impl ServerSetupSource for Unreadable {
        async fn checklist(&self) -> Result<serde_json::Value, String> {
            Err("relation \"GlobalConfig\" is gone".to_string())
        }
    }

    let step = |id: &str, tier: &str, status: &str, more: serde_json::Value| {
        let mut step = json!({
            "id": id, "tier": tier, "status": status,
            "isFinished": matches!(status, "done" | "skipped" | "confirmed"),
            "time": null, "sentThrough": null, "reason": null, "channels": [],
            "choice": null, "canChoose": null, "tests": [],
        });
        for (key, value) in more.as_object().into_iter().flatten() {
            step[key] = value.clone();
        }
        step
    };
    let answer = json!({
        "checks": [
            step("email", "required", "failing", json!({
                "time": "2026-12-17T09:30:00.000Z", "sentThrough": "smtp.example.com",
                "reason": "535 auth failed for password=hunter2",
            })),
            step("https", "required", "done", json!({})),
            step("master-admin-two-factor", "recommended", "not-set-up", json!({
                "masterAdminsWithoutTwoFactor": ["ada@example.com"],
            })),
            step("ai-provider", "optional", "not-set-up", json!({})),
        ],
        "openRequired": ["email"],
        "isHiddenForReader": false,
    });

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let without = PgInstallationHealthFindings::new(pool.clone())
        .evaluate_detailed()
        .await;
    assert!(!without
        .checked
        .iter()
        .any(|checked| checked == SERVER_SETUP_CHECK));

    let report = PgInstallationHealthFindings::new(pool.clone())
        .with_server_setup_source(Some(Arc::new(Checklist(answer.clone()))))
        .evaluate_detailed()
        .await;
    assert!(
        report
            .checked
            .iter()
            .any(|checked| checked == SERVER_SETUP_CHECK),
        "{:?}",
        report.unchecked
    );
    let email = report
        .findings
        .iter()
        .find(|finding| finding.id == "setup-email")
        .ok_or_else(|| format!("the findings: {:?}", ids(&report)))?;
    assert_eq!(email.level, InstallationHealthLevel::Fix);
    assert_eq!(email.title, "Email");
    assert!(
        email.sentence.starts_with(
            "Failing: emails have not gone out since 2026-12-17 09:30 UTC. smtp.example.com said: 535 auth failed for"
        ),
        "{}",
        email.sentence
    );
    assert!(!email.sentence.contains("hunter2"), "{}", email.sentence);
    let named = report
        .findings
        .iter()
        .find(|finding| finding.id == MASTER_ADMIN_WITHOUT_2FA)
        .ok_or_else(|| format!("the findings: {:?}", ids(&report)))?;
    assert_eq!(named.level, InstallationHealthLevel::Warn);
    assert_eq!(
        named.values.get("emails").map(String::as_str),
        Some("ada@example.com")
    );
    assert!(!ids(&report).contains(&"setup-ai-provider"));
    assert!(!ids(&report).contains(&"setup-https"));

    // Not all of it could be read: said so, and what was read is said.
    let mut partly = answer;
    partly["unreadable"] = json!(["the global LLM providers"]);
    let partly = PgInstallationHealthFindings::new(pool.clone())
        .with_server_setup_source(Some(Arc::new(Checklist(partly))))
        .evaluate_detailed()
        .await;
    assert!(!partly
        .checked
        .iter()
        .any(|checked| checked == SERVER_SETUP_CHECK));
    let unread = partly
        .unchecked
        .iter()
        .find(|unchecked| unchecked.check == SERVER_SETUP_CHECK)
        .ok_or("server-setup is not said as not all read")?;
    assert!(
        unread
            .sentence
            .contains("the global LLM providers could not be read"),
        "{}",
        unread.sentence
    );
    assert!(ids(&partly).contains(&"setup-email"));

    let failed = PgInstallationHealthFindings::new(pool)
        .with_server_setup_source(Some(Arc::new(Unreadable)))
        .evaluate_detailed()
        .await;
    assert!(!failed
        .checked
        .iter()
        .any(|checked| checked == SERVER_SETUP_CHECK));
    assert!(
        ids(&failed).contains(&"unchecked-server-setup"),
        "{:?}",
        ids(&failed)
    );
    Ok(())
}
