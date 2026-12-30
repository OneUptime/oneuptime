//! The telemetry OneUptime refuses (#14998, the Node release's
//! `telemetry-refusals` check, #12764): what each process that takes
//! telemetry writes to Valkey while it refuses anything, read by OneUptime
//! Health with each project's name from PostgreSQL.

use std::sync::Arc;

use ou_admin::capacity_plan::{
    read_capacity_plan, CapacityPlanFit, CapacityPlanReason, ScaleProfileName,
};
use ou_admin::health_findings::PgInstallationHealthFindings;
use ou_admin::instance_capacity_read::CapacitySources;
use ou_admin::status_health::InstallationHealthLevel;
use ou_admin::telemetry_refusals::{
    TelemetryIngestRefusalsFleet, TelemetryIngestRefusalsWrite,
    TelemetryIngestWalRefusedProjectSnapshot, TelemetryRefusalsKeys, TELEMETRY_REFUSALS_CHECK,
    TELEMETRY_REFUSED_ALL, TELEMETRY_REFUSED_BUFFER, TELEMETRY_REFUSED_BUFFER_PROJECT,
};
use ou_admin::HealthSettings;
use ou_cache::{CacheBackend, CacheStructures, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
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

/// What a process writes whose buffer on disk is half full: the projects it
/// refuses, each with its share of that buffer.
fn refusing(projects: &[(&str, u64)]) -> TelemetryIngestRefusalsWrite {
    TelemetryIngestRefusalsWrite {
        read_at: chrono::Utc::now().timestamp_millis(),
        valkey_memory_limit_percent: 85,
        is_refusing_all: false,
        used_memory_in_bytes: Some(1_000),
        max_memory_in_bytes: Some(1_000_000),
        is_queue_valkey_separate: false,
        wal_high_water_percent: 85,
        wal_release_percent: 68,
        wal_project_share_percent: 50,
        is_refusing_all_for_wal: false,
        wal_used_bytes: Some(600),
        wal_max_bytes: Some(1_000),
        wal_projects: projects
            .iter()
            .map(
                |(project_id, share_percent)| TelemetryIngestWalRefusedProjectSnapshot {
                    project_id: (*project_id).to_string(),
                    share_percent: *share_percent,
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

/// Two App processes refuse telemetry: one project's (both of them, one
/// holding more of its buffer), and another project's. OneUptime Health names
/// each refused project once, with the largest share any process holds of it
/// and the project's name; a process that refuses nothing any more takes back
/// what it wrote, and the project it alone refused is no longer said. What a
/// Node release's process refuses for the telemetry queue is not said: it
/// ends with that process (#17625).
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
    app_0.publish(&refusing(&[(&payments, 61)])).await;
    app_1
        .publish(&refusing(&[(&payments, 50), (&search, 50)]))
        .await;
    // What each wrote is in Valkey, in the Node release's shape, for a minute.
    let written = valkey
        .get(&format!("{}app-1:1", keys.process_prefix))
        .await?
        .ok_or("app-1's snapshot is in Valkey")?;
    let written: serde_json::Value = serde_json::from_str(&written)?;
    assert_eq!(written["process"], "app-1:1");
    assert_eq!(written["walProjects"][1]["projectId"], search.as_str());
    assert_eq!(written["walProjects"][1]["sharePercent"], 50);
    assert_eq!(written["projectQueueLimit"], 0);
    assert_eq!(written["projects"], serde_json::json!([]));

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
    let payments_id = format!("{TELEMETRY_REFUSED_BUFFER_PROJECT}-{payments}");
    let search_id = format!("{TELEMETRY_REFUSED_BUFFER_PROJECT}-{search}");
    let refused = |report: &ou_admin::health_findings::InstallationHealthReport| -> Vec<String> {
        ids(report)
            .into_iter()
            .filter(|id| id.starts_with("telemetry-refused"))
            .map(ToString::to_string)
            .collect()
    };
    assert_eq!(refused(&report), [payments_id.clone(), search_id.clone()]);
    let first = report
        .findings
        .iter()
        .find(|finding| finding.id == payments_id)
        .ok_or("the refused project")?;
    assert_eq!(first.level, InstallationHealthLevel::Warn);
    assert_eq!(
        first.sentence,
        "OneUptime is refusing telemetry from Payments: it holds 61% of the telemetry waiting in a buffer on disk to be stored in ClickHouse, and once that buffer is half full, OneUptime refuses a project that holds 50% of it or more. Its senders are told to retry later, and every other project is taken as before."
    );
    assert_eq!(
        first.admin_path.as_deref(),
        Some(format!("/admin/projects/{payments}/ingestion-budgets").as_str())
    );

    // app-1 refuses nothing any more, and a Node release's process refuses
    // Search's metrics for what waits in the queue.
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
    assert_eq!(refused(&report), [payments_id]);

    for process in ["app-0:1", "app-1:1", "node-app:9"] {
        valkey
            .delete(&format!("{}{process}", keys.process_prefix))
            .await?;
    }
    valkey.delete(&keys.index).await?;
    Ok(())
}

/// A process refuses every project's telemetry for its buffer on disk, and
/// another refuses one project that holds most of its own: OneUptime Health
/// says both, the first to fix and naming the host, the second naming the
/// project from PostgreSQL. A Node release's snapshot beside them, which
/// refuses every project's for Valkey's memory, is read as before. Once the
/// processes refuse nothing, nothing is said.
#[tokio::test]
async fn the_refusals_for_a_buffer_on_disk_are_said_beside_the_node_releases() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let keys = TelemetryRefusalsKeys::prefixed(&format!("ou-admin-test:{}:", Uuid::new_v4()));
    let payments = insert_project(&pool, "Payments").await?;

    let full = TelemetryIngestRefusalsFleet::new(Arc::clone(&valkey))
        .with_keys(keys.clone())
        .with_process_name("app-0:1");
    let half_full = TelemetryIngestRefusalsFleet::new(Arc::clone(&valkey))
        .with_keys(keys.clone())
        .with_process_name("app-1:1");
    let lines = refusing(&[]);
    full.publish(&TelemetryIngestRefusalsWrite {
        is_refusing_all_for_wal: true,
        wal_used_bytes: Some(930),
        ..lines.clone()
    })
    .await;
    half_full.publish(&refusing(&[(&payments, 74)])).await;
    let node = r#"{"readAt":1765000000000,"projectQueueLimit":10000,"valkeyMemoryLimitPercent":85,"isRefusingAll":true,"usedMemoryInBytes":900,"maxMemoryInBytes":1000,"isQueueValkeySeparate":false,"projects":[],"process":"node-app:9"}"#
        .to_string();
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

    let evaluate = || {
        PgInstallationHealthFindings::new(pool.clone())
            .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
            .with_telemetry_refusals_keys(keys.clone())
    };
    let report = evaluate().evaluate_detailed().await;
    let refused: Vec<&str> = ids(&report)
        .into_iter()
        .filter(|id| id.starts_with("telemetry-refused"))
        .collect();
    let payments_buffer = format!("{TELEMETRY_REFUSED_BUFFER_PROJECT}-{payments}");
    assert_eq!(
        refused,
        vec![
            TELEMETRY_REFUSED_ALL,
            TELEMETRY_REFUSED_BUFFER,
            payments_buffer.as_str()
        ],
        "{:?}",
        ids(&report)
    );
    let buffer = report
        .findings
        .iter()
        .find(|finding| finding.id == TELEMETRY_REFUSED_BUFFER)
        .ok_or("the buffer's refusal")?;
    assert_eq!(buffer.level, InstallationHealthLevel::Fix);
    assert!(
        buffer.sentence.contains("telemetry on app-0: the buffer on disk there, where telemetry waits to be stored in ClickHouse, is 93% full, and OneUptime refuses telemetry from 85% until it is under 68% again."),
        "{}",
        buffer.sentence
    );
    let project = report
        .findings
        .iter()
        .find(|finding| finding.id == payments_buffer)
        .ok_or("the project's refusal")?;
    assert_eq!(project.level, InstallationHealthLevel::Warn);
    assert!(
        project.sentence.starts_with(
            "OneUptime is refusing telemetry from Payments: it holds 74% of the telemetry waiting in a buffer on disk to be stored in ClickHouse"
        ),
        "{}",
        project.sentence
    );
    assert_eq!(
        project.admin_path.as_deref(),
        Some(format!("/admin/projects/{payments}/ingestion-budgets").as_str())
    );

    // Both buffers emptied: the processes take back what they wrote.
    full.publish(&lines).await;
    half_full.publish(&lines).await;
    valkey
        .delete(&format!("{}node-app:9", keys.process_prefix))
        .await?;
    let report = evaluate().evaluate_detailed().await;
    assert!(
        !ids(&report)
            .iter()
            .any(|id| id.starts_with("telemetry-refused")),
        "{:?}",
        ids(&report)
    );
    valkey.delete(&keys.index).await?;
    Ok(())
}

/// Telemetry that a process refuses for its buffer on disk moves the capacity
/// plan of a server on `small` up, everyone's or one project's, for as long as
/// it is refused and ClickHouse answers. What is refused for Valkey's memory is
/// Valkey's own row.
#[tokio::test]
async fn telemetry_refused_for_a_buffer_moves_the_capacity_plan_up() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (Some(url), Some(server)) = (
        ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)?,
        ou_testkit::ClickHouseServer::from_env()?,
    ) else {
        return Ok(());
    };
    let mut config = ClickHouseConfig::new(server.base_url.as_str());
    config.database = "default".to_string();
    config.username = server.username;
    config.password = server.password;
    let clickhouse = ClickHouseClient::new(config)?;
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let keys = TelemetryRefusalsKeys::prefixed(&format!("ou-admin-test:{}:", Uuid::new_v4()));
    let refusals = TelemetryIngestRefusalsFleet::new(Arc::clone(&valkey))
        .with_keys(keys.clone())
        .with_process_name("app-0:1");
    let env = EnvSource::from_pairs([
        ("KUBERNETES_SERVICE_HOST", "10.0.0.1"),
        ("ONEUPTIME_SCALE", "small"),
        ("ONEUPTIME_SCALE_PROFILE", "small"),
    ]);
    let settings = HealthSettings::from_env(&env, false);
    let payments = insert_project(&pool, "Payments").await?;
    let nothing = refusing(&[]);
    let everyones = TelemetryIngestRefusalsWrite {
        is_refusing_all_for_wal: true,
        ..nothing.clone()
    };
    let for_valkey = TelemetryIngestRefusalsWrite {
        is_refusing_all: true,
        ..nothing.clone()
    };
    for (what, refused, clickhouse, is_short) in [
        ("nothing", &nothing, Some(&clickhouse), false),
        (
            "the one project's",
            &refusing(&[(&payments, 100)]),
            Some(&clickhouse),
            true,
        ),
        ("everyone's", &everyones, Some(&clickhouse), true),
        ("everyone's, with ClickHouse away", &everyones, None, false),
        (
            "everyone's for Valkey's memory",
            &for_valkey,
            Some(&clickhouse),
            false,
        ),
        ("nothing any more", &nothing, Some(&clickhouse), false),
    ] {
        refusals.publish(refused).await;
        let sources = CapacitySources {
            pool: Some(&pool),
            valkey: None,
            clickhouse,
            settings: &settings,
        };
        let plan = read_capacity_plan(&sources, Some(&refusals), &settings.plan_install).await;
        assert_eq!(plan.current, Some(ScaleProfileName::Small), "{what}");
        assert_eq!(plan.measured.is_telemetry_refused, is_short, "{what}");
        let (recommended, reason, fit) = if is_short {
            (
                ScaleProfileName::Medium,
                CapacityPlanReason::Limits,
                CapacityPlanFit::Over,
            )
        } else {
            (
                ScaleProfileName::Small,
                CapacityPlanReason::Fits,
                CapacityPlanFit::Ok,
            )
        };
        assert_eq!(
            (plan.recommended, plan.reason, plan.fits[0].fit),
            (Some(recommended), reason, fit),
            "{what}"
        );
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
    let findings = PgInstallationHealthFindings::new(pool)
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
        .with_telemetry_refusals_keys(keys.clone())
        .with_telemetry_refused_from(1);
    let report = findings.evaluate_detailed().await;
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

    // What the processes wrote cannot be read: that is said, and what Health reads itself too.
    let kept_for = std::time::Duration::from_secs(60);
    valkey
        .set(&keys.index, "no set".to_string(), kept_for)
        .await?;
    let report = findings.evaluate_detailed().await;
    valkey.delete(&keys.index).await?;
    let is_all_refused = ids(&report).contains(&"telemetry-refused-all");
    assert_eq!(is_all_refused, has_max_memory, "{:?}", ids(&report));
    let mut unchecked = report.unchecked.iter();
    let unread = unchecked
        .find(|entry| entry.check == TELEMETRY_REFUSALS_CHECK)
        .ok_or("the check is said as not made")?;
    assert!(
        unread.sentence.starts_with("Could not be checked: "),
        "{}",
        unread.sentence
    );
    let mut checked = report.checked.iter();
    assert!(!checked.any(|check| check == TELEMETRY_REFUSALS_CHECK));
    Ok(())
}
