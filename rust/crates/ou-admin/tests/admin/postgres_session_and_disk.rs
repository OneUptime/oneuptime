//! PostgreSQL's session settings and its full disk (#14998, the
//! `postgres-health` row of table 2; the Node release's
//! `postgres-startup-params-stripped`, and the writes PostgreSQL refused for
//! its disk, #12766): read through a real pool, and from what a process kept
//! in a real Valkey. And PostgreSQL's health while every connection of the
//! pool is in use (#12767), read through a connection of the check's own.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use ou_admin::certificates::EncryptionSecrets;
use ou_admin::health_findings::{InstallationHealthReport, PgInstallationHealthFindings};
use ou_admin::postgres_health::{
    read_postgres_health_outside_pool, ExpectedSession, PostgresHealthSettings,
    POSTGRES_HEALTH_CHECK, POSTGRES_STARTUP_PARAMS_STRIPPED,
};
use ou_admin::status_health::InstallationHealthLevel;
use ou_admin::support_bundle_probes::postgres_session_diagnostics;
use ou_admin::HealthSettings;
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::setup::InstallKind;
use ou_config::{EnvSource, PostgresSessionSettings};
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection, PgPool};
use uuid::Uuid;

use crate::audit_coverage::state_with_pg;
use crate::support::TestResult;

fn ids(report: &InstallationHealthReport) -> Vec<&str> {
    report
        .findings
        .iter()
        .map(|finding| finding.id.as_str())
        .collect()
}

/// What OneUptime's pool asks for as each connection opens, by default.
fn expected() -> ExpectedSession {
    let session = PostgresSessionSettings::from_env(&EnvSource::new(), &mut Vec::new());
    ExpectedSession {
        lock_timeout_ms: session.lock_timeout_ms,
        statement_timeout_ms: session.statement_timeout_ms,
        disable_jit: session.disable_jit,
    }
}

/// What the support bundle says of the settings `pool`'s connections carry.
async fn bundled(pool: &PgPool, postgres_health: PostgresHealthSettings) -> Value {
    let secrets = EncryptionSecrets::new("an encryption secret", None);
    let state = state_with_pg(pool.clone(), secrets).with_health_settings(HealthSettings {
        postgres_health,
        ..HealthSettings::default()
    });
    postgres_session_diagnostics(&state, Utc::now()).await
}

/// A pool whose connections do not carry OneUptime's settings - as behind a
/// pooler that strips startup parameters - is worth a look; one whose
/// connections carry them is not. The support bundle says the same, with the
/// statements that set them for the role, and says so when it could not ask.
#[tokio::test]
async fn a_pool_without_the_connections_settings_is_said() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let settings = PostgresHealthSettings {
        session: Some(expected()),
        ..PostgresHealthSettings::default()
    };
    // The test's pool asks for nothing: what a pooler stripping them leaves.
    let stripped = PgInstallationHealthFindings::new(pool.clone())
        .with_postgres_health(settings)
        .evaluate_detailed()
        .await;
    assert!(
        stripped
            .checked
            .iter()
            .any(|check| check == POSTGRES_HEALTH_CHECK),
        "{:?}",
        stripped.unchecked
    );
    let found = stripped
        .findings
        .iter()
        .find(|finding| finding.id == POSTGRES_STARTUP_PARAMS_STRIPPED)
        .ok_or_else(|| format!("the stripped settings: {:?}", ids(&stripped)))?;
    assert_eq!(found.level, InstallationHealthLevel::Warn);
    assert_eq!(
        found.sentence,
        "An external connection pooler stripped PostgreSQL startup settings such as lock_timeout or jit=off, leaving queries without safety timeouts."
    );

    let section = bundled(&pool, settings).await;
    assert_eq!(section["startupParametersStripped"], true, "{section}");
    let warnings = section["warnings"].as_array().ok_or("the warnings")?;
    for (name, milliseconds) in [
        ("lock_timeout", expected().lock_timeout_ms),
        ("statement_timeout", expected().statement_timeout_ms),
    ] {
        let change = format!("SET {name} = '{milliseconds}ms';");
        let mut warned = warnings.iter().filter_map(Value::as_str);
        assert!(
            warned.any(|warning| warning.ends_with(&change)),
            "{change}: {section}"
        );
    }

    // The same database through a pool that opens its connections as
    // OneUptime's does.
    let session = PostgresSessionSettings::from_env(&EnvSource::new(), &mut Vec::new());
    let options: PgConnectOptions = (*pool.connect_options()).clone();
    let kept_pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(ou_db_pg::session::with_session_settings(options, &session))
        .await?;
    let kept = PgInstallationHealthFindings::new(kept_pool.clone())
        .with_postgres_health(settings)
        .evaluate_detailed()
        .await;
    assert!(
        !ids(&kept).contains(&POSTGRES_STARTUP_PARAMS_STRIPPED),
        "{:?}",
        ids(&kept)
    );
    let section = bundled(&kept_pool, settings).await;
    assert_eq!(section["startupParametersStripped"], false, "{section}");
    assert_eq!(section["lockTimeoutMs"], expected().lock_timeout_ms);
    assert_eq!(section["warnings"], json!([]));
    assert_eq!(section["error"], Value::Null);

    kept_pool.close().await;
    let section = bundled(&kept_pool, settings).await;
    assert!(section["error"].as_str() > Some(""), "{section}");
    assert_eq!(section["lockTimeout"], Value::Null);
    assert_eq!(section["startupParametersStripped"], false);
    assert_eq!(section["warnings"], json!([]));
    Ok(())
}

/// A process's statement PostgreSQL refused for its full disk is kept in
/// Valkey, and OneUptime Health says so while PostgreSQL answers - and, once
/// it does not, in PostgreSQL's own finding. A key of this test's own, taken
/// out after.
#[tokio::test]
async fn a_write_refused_for_the_full_disk_is_said_from_what_a_process_kept() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let key = format!("ou-admin-test:{}:disk-full-write", Uuid::new_v4());
    ou_db_pg::disk_full_writes::install_with_key(
        Arc::clone(&valkey) as Arc<dyn CacheBackend>,
        &key,
    );

    // A statement of this process PostgreSQL refused for its disk.
    let refused = sqlx::Error::Io(std::io::Error::other(
        "could not extend file \"base/16384/2619\": No space left on device",
    ));
    ou_db_pg::disk_full_writes::record(&refused);
    let mut kept = None;
    for _ in 0..40 {
        kept = valkey.get(&key).await?;
        if kept.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(kept.is_some(), "the refused write is kept in Valkey");

    let answering = PgInstallationHealthFindings::new(pool.clone())
        .with_install_kind(InstallKind::DockerCompose)
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
        .with_disk_full_write_key(&key)
        .evaluate_detailed()
        .await;
    let disk = answering
        .findings
        .iter()
        .find(|finding| finding.id == "postgres-disk")
        .ok_or_else(|| format!("the full disk: {:?}", ids(&answering)))?;
    assert_eq!(disk.level, InstallationHealthLevel::Fix);
    assert!(
        disk.sentence
            .starts_with("PostgreSQL refused a write of OneUptime's at "),
        "{}",
        disk.sentence
    );
    assert!(disk.sentence.contains("No space left on device"));

    // PostgreSQL stopped: nothing listens where it was.
    let options = PgConnectOptions::new()
        .host("127.0.0.1")
        .port(1)
        .username("postgres")
        .database("postgres");
    let gone = PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(1))
        .connect_lazy_with(options);
    let stopped = PgInstallationHealthFindings::new(gone)
        .with_install_kind(InstallKind::DockerCompose)
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
        .with_disk_full_write_key(&key)
        .evaluate_detailed()
        .await;
    valkey.delete(&key).await?;
    let postgres = stopped
        .findings
        .iter()
        .find(|finding| finding.id == "postgres")
        .ok_or_else(|| format!("PostgreSQL's own finding: {:?}", ids(&stopped)))?;
    assert_eq!(postgres.level, InstallationHealthLevel::Fix);
    assert!(
        postgres
            .sentence
            .starts_with("PostgreSQL does not answer, and at "),
        "{}",
        postgres.sentence
    );
    Ok(())
}

/// While every connection of OneUptime's pool is in use and PostgreSQL
/// answers, PostgreSQL's health is read through a connection of the check's
/// own, as the Node release's doctor read it (#12767): the check is made, the
/// transaction a session leaves open is named, and what that connection runs
/// without, opened as the pool opens its own, is said.
#[tokio::test]
async fn while_the_pool_is_full_postgres_health_is_read_through_a_connection_of_its_own(
) -> TestResult {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // A session that leaves a transaction open.
    let mut holder = PgConnection::connect(db.url()).await?;
    sqlx::query("SET application_name = 'leaves-it-open'")
        .execute(&mut holder)
        .await?;
    sqlx::query("BEGIN").execute(&mut holder).await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut holder)
        .await?;

    // OneUptime's pool, every connection it may open in use. Its
    // connections ask for none of OneUptime's settings, as behind a pooler
    // that strips them.
    let full = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(10))
        .connect_lazy_with((*pool.connect_options()).clone());
    let held = full.acquire().await?;
    let settings = PostgresHealthSettings {
        session: Some(expected()),
        ..PostgresHealthSettings::default()
    };

    let snapshot = read_postgres_health_outside_pool(&full, &settings).await?;
    assert!(snapshot.unread.is_empty(), "{:?}", snapshot.unread);
    let open = snapshot
        .vacuum_holders
        .as_ref()
        .and_then(|holders| holders.oldest_transaction.clone())
        .ok_or("the open transaction")?;
    assert_eq!(open.pid, pid);
    assert_eq!(open.application.as_deref(), Some("leaves-it-open"));

    let report = PgInstallationHealthFindings::new(full.clone())
        .with_install_kind(InstallKind::DockerCompose)
        .with_postgres_health(settings)
        .evaluate_detailed()
        .await;
    drop(held);
    sqlx::query("ROLLBACK").execute(&mut holder).await?;
    full.close().await;
    let postgres = report
        .findings
        .iter()
        .find(|finding| finding.id == "postgres")
        .ok_or_else(|| format!("the full pool: {:?}", ids(&report)))?;
    assert!(
        postgres
            .sentence
            .starts_with("OneUptime's pool is full while PostgreSQL answers"),
        "{}",
        postgres.sentence
    );
    assert!(
        report
            .checked
            .iter()
            .any(|check| check == POSTGRES_HEALTH_CHECK),
        "{:?}",
        report.unchecked
    );
    assert!(
        ids(&report).contains(&POSTGRES_STARTUP_PARAMS_STRIPPED),
        "{:?}",
        ids(&report)
    );
    Ok(())
}
