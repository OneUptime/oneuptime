//! The datastores' versions (#14998, table 3; the Node release's
//! `datastoreVersionFindings`, #12893), and the audit log entries ClickHouse
//! did not store (#12933, `auditLogEntryFindings`): read from a real
//! PostgreSQL, ClickHouse and Valkey, and from the audit log's queue.

use std::sync::Arc;
use std::time::Duration;

use chrono::NaiveDate;
use ou_admin::datastore_versions::read_clickhouse_version;
use ou_admin::health_findings::{InstallationHealthReport, PgInstallationHealthFindings};
use ou_admin::status_health::InstallationHealthLevel;
use ou_admin::valkey_health::read_valkey_health;
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::setup::InstallKind;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_jobs::{EnqueueJob, JobFailure, NackOutcome, PgJobQueue};
use serde_json::json;
use uuid::Uuid;

use crate::support::TestResult;

fn ids(report: &InstallationHealthReport) -> Vec<&str> {
    report
        .findings
        .iter()
        .map(|finding| finding.id.as_str())
        .collect()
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

/// Each datastore that answers says the version it runs, and it is judged
/// against those OneUptime runs on: today they are all ones it runs on, and
/// the day PostgreSQL's project stops fixing its version comes.
#[tokio::test]
async fn each_datastores_version_is_read_and_judged_against_those_oneuptime_runs_on() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((clickhouse, valkey)) = datastores().await? else {
        return Ok(());
    };
    // What each says it runs.
    let clickhouse_version = read_clickhouse_version(&clickhouse)
        .await
        .ok_or("ClickHouse says its version")?;
    assert!(
        clickhouse_version.starts_with(|c: char| c.is_ascii_digit()),
        "{clickhouse_version}"
    );
    let key = format!("ou-admin-test:{}:valkey-readings", Uuid::new_v4());
    let (info, _) = read_valkey_health(&valkey, &key).await?;
    let valkey_version = info.valkey_version.ok_or("Valkey says its version")?;
    assert!(valkey_version.starts_with(|c: char| c.is_ascii_digit()));
    let postgres_version: String = sqlx::query_scalar("SHOW server_version")
        .fetch_one(&pool)
        .await?;
    let postgres_major: u32 = postgres_version
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .and_then(|major| major.parse().ok())
        .ok_or("PostgreSQL's major version")?;

    let evaluator = || {
        PgInstallationHealthFindings::new(pool.clone())
            .with_install_kind(InstallKind::DockerCompose)
            .with_clickhouse(Arc::clone(&clickhouse))
            .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
            .with_valkey_readings_key(&key)
    };
    // The versions the test runs on are ones OneUptime runs on, today.
    let today = evaluator().evaluate_detailed().await;
    assert!(
        !ids(&today)
            .iter()
            .any(|id| id.starts_with("datastore-version-")),
        "{:?}",
        ids(&today)
    );

    // In 2031 every PostgreSQL from 15 to 18 is past the day its project
    // stops fixing it; the ClickHouse a new install runs and Valkey have no
    // such day here.
    let later = evaluator()
        .with_datastore_versions_read_on(NaiveDate::from_ymd_opt(2031, 1, 1).ok_or("a day")?)
        .evaluate_detailed()
        .await;
    if (15..=18).contains(&postgres_major) {
        let found = later
            .findings
            .iter()
            .find(|finding| finding.id == "datastore-version-end-of-life-postgresql")
            .ok_or_else(|| format!("PostgreSQL's end of life: {:?}", ids(&later)))?;
        assert_eq!(found.level, InstallationHealthLevel::Warn);
        assert!(
            found.sentence.starts_with(&format!(
                "PostgreSQL {postgres_major} reached end of life on "
            )),
            "{}",
            found.sentence
        );
        assert!(found
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("npm run upgrade-postgres")));
        assert_eq!(
            found.guide_path.as_deref(),
            Some("/docs/installation/upgrading#supported-versions")
        );
    }
    assert!(!ids(&later)
        .iter()
        .any(|id| id.ends_with("-clickhouse") || id.ends_with("-valkey")));
    valkey.delete(&key).await?;
    Ok(())
}

/// The audit log's entries ClickHouse refused are queued, and a job that
/// fails for good keeps them: OneUptime Health says how many are kept, until
/// they are retried.
#[tokio::test]
async fn audit_log_entries_clickhouse_did_not_store_are_said_until_retried() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let queue = PgJobQueue::new(pool.clone());
    queue.ensure_schema().await?;
    let evaluator = || {
        PgInstallationHealthFindings::new(pool.clone())
            .with_install_kind(InstallKind::DockerCompose)
            .with_enterprise_edition(Some(true))
    };
    let before = evaluator().evaluate_detailed().await;
    assert!(before.checked.iter().any(|check| check == "queues"));
    assert!(!ids(&before).contains(&"audit-log-entries-not-stored"));

    // Two writes of the audit log that ClickHouse refused, each tried once
    // more by the queue's worker, and failed for good.
    for entry in 0..2 {
        let mut job = EnqueueJob::new(
            "AuditLogWrite",
            json!({ "jobName": "AuditLogWrite", "rows": [{ "entry": entry }] }),
        );
        job.max_attempts = 1;
        queue.enqueue(&job).await?;
        let claimed = queue
            .claim_next("AuditLogWrite", "worker-1", Duration::from_secs(60))
            .await?
            .ok_or("the job is claimed")?;
        let outcome = queue
            .fail(
                claimed.id,
                "worker-1",
                &JobFailure::reason("ClickHouse refused the insert"),
                Duration::from_secs(1),
                Duration::from_secs(1),
            )
            .await?;
        assert_eq!(outcome, NackOutcome::DeadLettered);
    }

    let after = evaluator().evaluate_detailed().await;
    let found = after
        .findings
        .iter()
        .find(|finding| finding.id == "audit-log-entries-not-stored")
        .ok_or_else(|| format!("the audit log entries: {:?}", ids(&after)))?;
    assert_eq!(found.level, InstallationHealthLevel::Warn);
    assert_eq!(
        found.sentence,
        "At least 2 audit log entries could not be stored in ClickHouse. Each is kept until it is retried or discarded."
    );
    assert_eq!(
        found.fix_sentence.as_deref(),
        Some("Once ClickHouse accepts inserts, retry them on the first page of OneUptime Health.")
    );
    assert_eq!(found.admin_path.as_deref(), Some("/admin/health/queues"));
    assert_eq!(
        found.guide_path.as_deref(),
        Some("/docs/self-hosted/architecture#when-audit-log-entries-could-not-be-stored")
    );
    // The Community Edition has no Background Queues page to link to.
    let community = PgInstallationHealthFindings::new(pool.clone())
        .with_enterprise_edition(Some(false))
        .evaluate_detailed()
        .await;
    assert_eq!(
        community
            .findings
            .iter()
            .find(|finding| finding.id == "audit-log-entries-not-stored")
            .and_then(|finding| finding.admin_path.as_deref()),
        Some("/admin/health")
    );

    // Retried, they wait in the queue again: none is kept.
    sqlx::query(
        r#"WITH "retried" AS (DELETE FROM "ou_job_dead_letters" WHERE "queue" = 'AuditLogWrite' RETURNING "payload")
           INSERT INTO "ou_jobs" ("queue", "payload", "status", "attempts", "available_at")
           SELECT 'AuditLogWrite', "payload", 'queued', 0, NOW() FROM "retried""#,
    )
    .execute(&pool)
    .await?;
    let retried = evaluator().evaluate_detailed().await;
    assert!(!ids(&retried).contains(&"audit-log-entries-not-stored"));
    Ok(())
}
