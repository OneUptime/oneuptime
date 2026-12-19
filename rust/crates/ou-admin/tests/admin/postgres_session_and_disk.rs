//! PostgreSQL's session settings and its full disk (#14998, the
//! `postgres-health` row of table 2; the Node release's
//! `postgres-startup-params-stripped`, and the writes PostgreSQL refused for
//! its disk, #12766): read through a real pool, and from what a process kept
//! in a real Valkey.

use std::sync::Arc;
use std::time::Duration;

use ou_admin::health_findings::{InstallationHealthReport, PgInstallationHealthFindings};
use ou_admin::postgres_health::{
    ExpectedSession, PostgresHealthSettings, POSTGRES_HEALTH_CHECK,
    POSTGRES_STARTUP_PARAMS_STRIPPED,
};
use ou_admin::status_health::InstallationHealthLevel;
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::setup::InstallKind;
use ou_config::{EnvSource, PostgresSessionSettings};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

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

/// A pool whose connections do not carry OneUptime's settings - as behind a
/// pooler that strips startup parameters - is worth a look; one whose
/// connections carry them is not.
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
    kept_pool.close().await;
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
