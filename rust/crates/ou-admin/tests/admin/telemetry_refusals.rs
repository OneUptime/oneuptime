//! The telemetry OneUptime refuses (#14998, the Node release's
//! `telemetry-refusals` check, #12764): what each process that takes
//! telemetry writes to Valkey while it refuses anything, read by OneUptime
//! Health with each project's name from PostgreSQL.

use std::sync::Arc;

use ou_admin::health_findings::PgInstallationHealthFindings;
use ou_admin::status_health::InstallationHealthLevel;
use ou_admin::telemetry_refusals::{
    TelemetryIngestRefusalsFleet, TelemetryIngestRefusalsWrite,
    TelemetryIngestRefusedProjectSnapshot, TelemetryRefusalsKeys, TELEMETRY_REFUSALS_CHECK,
};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::TestResult;

async fn insert_project(pool: &PgPool, name: &str) -> Result<String, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $3)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("test-{id}"))
    .execute(pool)
    .await?;
    Ok(id.to_string())
}

fn refusing(projects: &[(&str, &str, u64)]) -> TelemetryIngestRefusalsWrite {
    TelemetryIngestRefusalsWrite {
        read_at: chrono::Utc::now().timestamp_millis(),
        project_queue_limit: 10_000,
        valkey_memory_limit_percent: 85,
        is_refusing_all: false,
        used_memory_in_bytes: Some(1_000),
        max_memory_in_bytes: Some(1_000_000),
        is_queue_valkey_separate: false,
        projects: projects
            .iter()
            .map(
                |(project_id, signal, batches)| TelemetryIngestRefusedProjectSnapshot {
                    project_id: (*project_id).to_string(),
                    signal: (*signal).to_string(),
                    estimated_queued_batches: *batches,
                },
            )
            .collect(),
    }
}

fn ids(report: &ou_admin::health_findings::InstallationHealthReport) -> Vec<&str> {
    report
        .findings
        .iter()
        .map(|finding| finding.id.as_str())
        .collect()
}

/// Two App processes refuse telemetry: one project's logs (both of them, one
/// counting more waiting), and another project's traces. OneUptime Health
/// names each refused project and signal once, with the most any process
/// counted and the project's name; a process that refuses nothing any more
/// takes back what it wrote, and the project it alone refused is no longer
/// said. A snapshot a Node release wrote is read too.
#[tokio::test]
async fn the_projects_the_processes_refuse_telemetry_from_are_named_once_each() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let keys = TelemetryRefusalsKeys::prefixed(&format!("ou-admin-test:{}:", Uuid::new_v4()));
    let payments = insert_project(&pool, "Payments").await?;
    let search = insert_project(&pool, "Search").await?;

    let app_0 = TelemetryIngestRefusalsFleet::new(Arc::clone(&valkey))
        .with_keys(keys.clone())
        .with_process_name("app-0:1");
    let app_1 = TelemetryIngestRefusalsFleet::new(Arc::clone(&valkey))
        .with_keys(keys.clone())
        .with_process_name("app-1:1");
    app_0
        .publish(&refusing(&[(&payments, "logs", 12_000)]))
        .await;
    app_1
        .publish(&refusing(&[
            (&payments, "logs", 13_000),
            (&search, "traces", 11_000),
        ]))
        .await;
    // What each wrote is in Valkey, in the Node release's shape, for a minute.
    let written = valkey
        .get(&format!("{}app-1:1", keys.process_prefix))
        .await?
        .ok_or("app-1's snapshot is in Valkey")?;
    let written: serde_json::Value = serde_json::from_str(&written)?;
    assert_eq!(written["process"], "app-1:1");
    assert_eq!(written["projects"][1]["signal"], "traces");
    assert_eq!(written["projects"][1]["estimatedQueuedBatches"], 11_000);

    let evaluate = || {
        PgInstallationHealthFindings::new(pool.clone())
            .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
            .with_telemetry_refusals_keys(keys.clone())
    };
    let report = evaluate().evaluate_detailed().await;
    assert!(
        report
            .checked
            .iter()
            .any(|checked| checked == TELEMETRY_REFUSALS_CHECK),
        "{:?}",
        report.unchecked
    );
    let logs = report
        .findings
        .iter()
        .find(|finding| finding.id == format!("telemetry-refused-project-{payments}-logs"))
        .ok_or_else(|| format!("the refused logs: {:?}", ids(&report)))?;
    assert_eq!(logs.level, InstallationHealthLevel::Warn);
    assert_eq!(
        logs.sentence,
        "OneUptime is refusing telemetry from Payments: about 13000 batches of logs wait in the telemetry queue, more than the 10000 batches a project may have waiting of one kind (TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT). Only that kind is refused: its senders are told to retry later, and every other project is taken as before."
    );
    assert_eq!(
        logs.admin_path.as_deref(),
        Some(format!("/admin/projects/{payments}/ingestion-budgets").as_str())
    );
    let traces_id = format!("telemetry-refused-project-{search}-traces");
    assert!(report
        .findings
        .iter()
        .any(|finding| finding.id == traces_id));
    assert_eq!(
        report
            .findings
            .iter()
            .filter(|finding| finding.id.starts_with("telemetry-refused"))
            .count(),
        2,
        "{:?}",
        ids(&report)
    );

    // app-1 refuses nothing any more, and a Node release's process refuses
    // Search's metrics.
    app_1.publish(&refusing(&[])).await;
    assert_eq!(
        valkey
            .get(&format!("{}app-1:1", keys.process_prefix))
            .await?,
        None
    );
    let node = format!(
        r#"{{"readAt":1765000000000,"projectQueueLimit":10000,"valkeyMemoryLimitPercent":85,"isRefusingAll":false,"usedMemoryInBytes":null,"maxMemoryInBytes":null,"isQueueValkeySeparate":false,"projects":[{{"projectId":"{search}","signal":"metrics","estimatedQueuedBatches":10500}}],"process":"node-app:9"}}"#
    );
    valkey
        .set(
            &format!("{}node-app:9", keys.process_prefix),
            node,
            std::time::Duration::from_secs(60),
        )
        .await?;
    valkey
        .set_add_with_expiry(
            &keys.index,
            "node-app:9",
            std::time::Duration::from_secs(60),
        )
        .await?;
    let report = evaluate().evaluate_detailed().await;
    let refused: Vec<&str> = ids(&report)
        .into_iter()
        .filter(|id| id.starts_with("telemetry-refused"))
        .collect();
    let payments_logs = format!("telemetry-refused-project-{payments}-logs");
    let search_metrics = format!("telemetry-refused-project-{search}-metrics");
    assert_eq!(
        refused,
        vec![payments_logs.as_str(), search_metrics.as_str()],
        "{:?}",
        ids(&report)
    );
    let logs = report
        .findings
        .iter()
        .find(|finding| finding.id == payments_logs)
        .ok_or("the refused logs")?;
    assert!(logs.sentence.contains("about 12000 batches of logs"));

    for process in ["app-0:1", "app-1:1", "node-app:9"] {
        valkey
            .delete(&format!("{}{process}", keys.process_prefix))
            .await?;
    }
    valkey.delete(&keys.index).await?;
    Ok(())
}

/// Without Valkey there is nothing the processes wrote: the check is said
/// as not made, never as all well. While Valkey is past the line from which
/// OneUptime refuses telemetry, as Health reads it, every project's is
/// refused, even before a process has said so.
#[tokio::test]
async fn without_valkey_the_check_is_not_made_and_a_full_valkey_refuses_everyones() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let report = PgInstallationHealthFindings::new(pool.clone())
        .evaluate_detailed()
        .await;
    let not_made = report
        .unchecked
        .iter()
        .find(|entry| entry.check == TELEMETRY_REFUSALS_CHECK)
        .ok_or("the check is said as not made")?;
    assert_eq!(
        not_made.sentence,
        "Could not be checked: Valkey is not set up on this server"
    );
    assert!(!ids(&report)
        .iter()
        .any(|id| id.starts_with("telemetry-refused")));

    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let keys = TelemetryRefusalsKeys::prefixed(&format!("ou-admin-test:{}:", Uuid::new_v4()));
    // A line of 1%: the test Valkey is past it as soon as it has a maxmemory.
    let info = valkey.info().await?;
    let has_max_memory = info
        .lines()
        .find_map(|line| line.strip_prefix("maxmemory:"))
        .is_some_and(|max| max.trim().parse::<u64>().is_ok_and(|max| max > 0));
    let report = PgInstallationHealthFindings::new(pool)
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
        .with_telemetry_refusals_keys(keys)
        .with_telemetry_refused_from(1)
        .evaluate_detailed()
        .await;
    let all = report
        .findings
        .iter()
        .find(|finding| finding.id == "telemetry-refused-all");
    if has_max_memory {
        let all = all.ok_or_else(|| format!("every project's refused: {:?}", ids(&report)))?;
        assert_eq!(all.level, InstallationHealthLevel::Fix);
        assert!(all.sentence.contains("OneUptime refuses telemetry from 1%"));
    } else {
        // Without a maxmemory there is no share of it to measure.
        assert!(all.is_none(), "{:?}", ids(&report));
    }
    Ok(())
}
