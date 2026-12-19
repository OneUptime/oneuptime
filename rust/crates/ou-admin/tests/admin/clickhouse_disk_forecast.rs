//! When ClickHouse's disk fills (#14998, the `clickhouse-disk` row of table
//! 2; the Node release's `clickhouse-disk-forecast`, #12799): the real
//! ClickHouse's disks, read on every replica, forecast from the hourly
//! samples the Workers keep in a real PostgreSQL.

use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_admin::health_findings::{InstallationHealthReport, PgInstallationHealthFindings};
use ou_admin::status_health::InstallationHealthLevel;
use ou_config::setup::InstallKind;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use serde::Deserialize;
use uuid::Uuid;

use crate::support::TestResult;

fn ids(report: &InstallationHealthReport) -> Vec<&str> {
    report
        .findings
        .iter()
        .map(|finding| finding.id.as_str())
        .collect()
}

#[derive(Deserialize)]
struct Disk {
    host: String,
    name: String,
    free: f64,
    total: f64,
}

/// A disk that its samples show filling within ten days is forecast to:
/// OneUptime Health says when, at what rate, with the install's fix.
#[tokio::test]
async fn a_disk_its_samples_show_filling_within_two_weeks_is_said() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(clickhouse) = ou_testkit::service_url(ou_testkit::CLICKHOUSE_URL_VAR)? else {
        return Ok(());
    };
    let url = url::Url::parse(&clickhouse)?;
    let mut base = url.clone();
    let _ = (base.set_username(""), base.set_password(None));
    let mut config = ClickHouseConfig::new(base.as_str().trim_end_matches('/'));
    config.database = "default".to_string();
    config.username = url.username().to_string();
    config.password = url.password().unwrap_or_default().to_string();
    let client = Arc::new(ClickHouseClient::new(config)?);

    // The disk the capacity samples are kept of, as ClickHouse names it.
    let disk = client
        .query_readonly_json_rows::<Disk>(
            "SELECT hostName() AS host, name, toFloat64(free_space) AS free, toFloat64(total_space) AS total \
             FROM system.disks WHERE total_space > 0 AND is_remote = 0 AND is_read_only = 0 AND is_broken = 0 \
             ORDER BY name LIMIT 1",
            10,
        )
        .await?
        .into_iter()
        .next()
        .ok_or("a ClickHouse disk")?;
    let used = disk.total - disk.free;
    // Two weeks of samples, a day apart, at a tenth of its free room a day.
    let per_day = disk.free / 10.0;
    let scope = format!("{} {}", disk.host, disk.name);
    for days_ago in 0..15_i64 {
        sqlx::query(
            r#"INSERT INTO "InstanceCapacitySample" ("_id", "createdAt", "updatedAt", "version", "check", "scope", "value", "limit", "sampledAt")
               VALUES ($1, NOW(), NOW(), 1, 'clickhouse-disk', $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(&scope)
        .bind((used - per_day * days_ago as f64).max(0.0))
        .bind(disk.total)
        .bind(Utc::now() - Duration::days(days_ago) - Duration::minutes(5))
        .execute(&pool)
        .await?;
    }

    let report = PgInstallationHealthFindings::new(pool.clone())
        .with_install_kind(InstallKind::Kubernetes)
        .with_clickhouse(Arc::clone(&client))
        .with_clickhouse_cluster("oneuptime")
        .evaluate_detailed()
        .await;
    assert!(
        report
            .checked
            .iter()
            .any(|check| check == "clickhouse-disk"),
        "{:?}",
        report.unchecked
    );
    let found = report
        .findings
        .iter()
        .find(|finding| finding.id == "clickhouse-disk-forecast")
        .ok_or_else(|| format!("the disk's forecast: {:?}", ids(&report)))?;
    assert!(matches!(
        found.level,
        InstallationHealthLevel::Warn | InstallationHealthLevel::Fix
    ));
    assert!(
        found
            .sentence
            .starts_with(&format!("ClickHouse's disk {scope} fills in about ")),
        "{}",
        found.sentence
    );
    assert!(found
        .times
        .as_ref()
        .is_some_and(|times| times.contains_key("date")));
    assert!(
        found
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("Helm")),
        "{:?}",
        found.fix_sentence
    );
    // The disk is named once: the forecast's finding, not the fullest's too.
    assert_eq!(
        report
            .findings
            .iter()
            .filter(|finding| finding.values.get("disk") == Some(&scope))
            .count(),
        1
    );
    Ok(())
}
