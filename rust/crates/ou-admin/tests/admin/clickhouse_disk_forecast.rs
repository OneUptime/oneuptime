//! When ClickHouse's disk fills (#14998, the `clickhouse-disk` row of table
//! 2; the Node release's `clickhouse-disk-forecast`, #12799): the real
//! ClickHouse's disks, read on every replica, forecast from the hourly
//! samples the Workers keep in a real PostgreSQL.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_admin::capacity_plan::{read_capacity_plan, SteadyStateBasis};
use ou_admin::clickhouse_growth::forget_clickhouse_disk_partitions;
use ou_admin::health_findings::{InstallationHealthReport, PgInstallationHealthFindings};
use ou_admin::instance_capacity::{
    sample_forecast, CapacityCheck, ForecastBasis, Growth, TrendPoint,
};
use ou_admin::instance_capacity_read::{read_capacity_answer_from, CapacitySources};
use ou_admin::status_health::InstallationHealthLevel;
use ou_admin::HealthSettings;
use ou_config::setup::InstallKind;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use serde::Deserialize;
use sqlx::PgPool;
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

/// Five consecutive daily samples (four daily changes >= `FORECAST_MINIMUM_CHANGES`)
/// growing by `disk.free / 10.0` per day so the disk's remaining free space fills in
/// ten days regardless of how empty the runner's filesystem currently is. Stepping up
/// from `max(used - 4 * per_day, 0.0)` keeps every sample inside `[0, disk.total]` and
/// avoids clamping older days to `0.0` (which drove `median_daily_change` to `0.0` on
/// CI runners with ~70% free disk space).
fn steep_disk_sample_points(used: f64, free: f64, now: DateTime<Utc>) -> Vec<(DateTime<Utc>, f64)> {
    const CHANGE_DAYS: i64 = 4;
    let per_day = free / 10.0;
    let start = (used - per_day * CHANGE_DAYS as f64).max(0.0);
    (0..=CHANGE_DAYS)
        .map(|days_ago| {
            let value = start + per_day * (CHANGE_DAYS - days_ago) as f64;
            let sampled_at = now - Duration::days(days_ago) - Duration::minutes(5);
            (sampled_at, value)
        })
        .collect()
}

async fn seed_steep_disk_samples(
    pool: &PgPool,
    scope: &str,
    disk: &Disk,
    now: DateTime<Utc>,
) -> TestResult {
    let used = disk.total - disk.free;
    for (sampled_at, value) in steep_disk_sample_points(used, disk.free, now) {
        sqlx::query(
            r#"INSERT INTO "InstanceCapacitySample" ("_id", "createdAt", "updatedAt", "version", "check", "scope", "value", "limit", "sampledAt")
               VALUES ($1, NOW(), NOW(), 1, 'clickhouse-disk', $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(scope)
        .bind(value)
        .bind(disk.total)
        .bind(sampled_at)
        .execute(pool)
        .await?;
    }
    Ok(())
}

#[test]
fn steep_disk_samples_forecast_ten_days_even_on_mostly_empty_runner_disks() {
    let now = Utc::now();
    // 30% full (CI runner after free-disk-space: 43 GB used, 102 GB free) and 5% full.
    for (used, free) in [(43.0, 102.0), (5.0, 95.0), (80.0, 20.0)] {
        let total = used + free;
        let trend: Vec<TrendPoint> = steep_disk_sample_points(used, free, now)
            .into_iter()
            .rev()
            .map(|(at, value)| {
                assert!(
                    (0.0..=total).contains(&value),
                    "sample {value} out of [0, {total}]"
                );
                TrendPoint {
                    time: at.timestamp_millis(),
                    value,
                    limit: Some(total),
                }
            })
            .collect();
        let forecast = sample_forecast(&trend, used, Some(total), now);
        assert!(
            matches!(forecast.growth, Growth::Days(days) if (days - 10.0).abs() < 0.01),
            "used={used}, free={free}: {forecast:?}"
        );
    }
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
    let scope = format!("{} {}", disk.host, disk.name);
    seed_steep_disk_samples(&pool, &scope, &disk, Utc::now()).await?;
    forget_clickhouse_disk_partitions();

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

/// When ClickHouse holds at least three complete days of daily partitions with
/// a retention TTL that keeps the disk well below its size, both OneUptime
/// Health > Capacity (`read_capacity_answer_from`) and `clickhouse-disk-forecast`
/// forecast from the partitions (settling below the limit), overriding steep
/// hourly samples (#15614).
#[tokio::test]
async fn partitions_with_retention_say_the_disk_settles_even_when_samples_are_steep() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(clickhouse_url) = ou_testkit::service_url(ou_testkit::CLICKHOUSE_URL_VAR)? else {
        return Ok(());
    };
    let url = url::Url::parse(&clickhouse_url)?;
    let mut base = url.clone();
    let _ = (base.set_username(""), base.set_password(None));
    let test_db = format!("ou_ch_growth_{}", Uuid::new_v4().simple());

    let make_client =
        |db: &str| -> Result<Arc<ClickHouseClient>, Box<dyn std::error::Error + Send + Sync>> {
            let mut config = ClickHouseConfig::new(base.as_str().trim_end_matches('/'));
            config.database = db.to_string();
            config.username = url.username().to_string();
            config.password = url.password().unwrap_or_default().to_string();
            Ok(Arc::new(ClickHouseClient::new(config)?))
        };

    let admin_ch = make_client("default")?;
    admin_ch
        .execute(&format!("CREATE DATABASE IF NOT EXISTS {test_db}"))
        .await?;
    let client = make_client(&test_db)?;

    // Create a daily-partitioned table with 14-day retention TTL and insert 5 complete days.
    client
        .execute(
            "CREATE TABLE LogItemV3 (t DateTime, expires_at DateTime, body String) \
             ENGINE = MergeTree() PARTITION BY toYYYYMMDD(t) ORDER BY t TTL expires_at",
        )
        .await?;
    let now = Utc::now();
    for days_ago in 1..=5_i64 {
        let ts = (now - Duration::days(days_ago)).format("%Y-%m-%d 12:00:00");
        let exp = (now - Duration::days(days_ago) + Duration::days(14)).format("%Y-%m-%d 12:00:00");
        client
            .execute(&format!(
                "INSERT INTO LogItemV3 VALUES ('{ts}', '{exp}', 'hello world')"
            ))
            .await?;
    }

    // Seed steep hourly samples in Postgres that alone would forecast filling in 10 days.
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
    let scope = format!("{} {}", disk.host, disk.name);
    seed_steep_disk_samples(&pool, &scope, &disk, now).await?;

    forget_clickhouse_disk_partitions();

    // 1. Capacity page / weekly digest (`read_capacity_answer_from`) forecasts from partitions.
    let settings = HealthSettings::default();
    let sources = CapacitySources {
        pool: Some(&pool),
        valkey: None,
        clickhouse: Some(client.as_ref()),
        settings: &settings,
    };
    let answer = read_capacity_answer_from(&sources).await;
    let ch_check = answer
        .results
        .iter()
        .find(|c| c.check == CapacityCheck::ClickhouseDisk)
        .ok_or("clickhouse-disk check")?;
    let forecast = ch_check.forecast.as_ref().ok_or("disk forecast")?;
    assert_eq!(forecast.basis, Some(ForecastBasis::Partitions));
    assert_eq!(forecast.growth, Growth::NotGrowing);
    assert!(
        matches!(forecast.settles_at, Some(Some(_))),
        "expected settlesAt bytes: {forecast:?}"
    );

    // 2. The capacity plan sizes ClickHouse's volume by the same.
    let plan = read_capacity_plan(&sources, None, &settings.plan_install).await;
    assert_eq!(
        plan.disk.map(|disk| disk.basis),
        Some(SteadyStateBasis::Partitions)
    );

    // 3. OneUptime Health's `clickhouse-disk-forecast` also reads the partition forecast
    //    and raises NO false alarm even though hourly samples looked steep.
    let report = PgInstallationHealthFindings::new(pool.clone())
        .with_install_kind(InstallKind::Kubernetes)
        .with_clickhouse(Arc::clone(&client))
        .with_clickhouse_cluster("oneuptime")
        .evaluate_detailed()
        .await;
    assert!(
        report
            .findings
            .iter()
            .all(|finding| finding.id != "clickhouse-disk-forecast"),
        "expected no clickhouse-disk-forecast when partitions settle under retention: {:?}",
        report.findings
    );

    let _ = admin_ch
        .execute(&format!("DROP DATABASE IF EXISTS {test_db}"))
        .await;
    Ok(())
}
