//! Telemetry kept past its retention (#14998, the `clickhouse-health` row of
//! table 2; the Node release's `retention-not-applied`, #12779): read from
//! every replica's `system.parts` on a real ClickHouse, in a database of this
//! test's own, dropped after.

use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_admin::clickhouse_health::CLICKHOUSE_HEALTH_CHECK;
use ou_admin::health_findings::{InstallationHealthReport, PgInstallationHealthFindings};
use ou_admin::status_health::InstallationHealthLevel;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use uuid::Uuid;

use crate::support::TestResult;

fn ids(report: &InstallationHealthReport) -> Vec<&str> {
    report
        .findings
        .iter()
        .map(|finding| finding.id.as_str())
        .collect()
}

/// A client of the test ClickHouse, on `database`; `None` to skip.
fn client_on(
    database: &str,
) -> Result<Option<ClickHouseClient>, Box<dyn std::error::Error + Send + Sync>> {
    let Some(clickhouse) = ou_testkit::service_url(ou_testkit::CLICKHOUSE_URL_VAR)? else {
        return Ok(None);
    };
    let url = url::Url::parse(&clickhouse)?;
    let mut base = url.clone();
    let _ = (base.set_username(""), base.set_password(None));
    let mut config = ClickHouseConfig::new(base.as_str().trim_end_matches('/'));
    config.database = database.to_string();
    config.username = url.username().to_string();
    config.password = url.password().unwrap_or_default().to_string();
    Ok(Some(ClickHouseClient::new(config)?))
}

/// A day of logs written before the table had its TTL, older than the
/// retention its other days show and two days more, is kept past its
/// retention: OneUptime Health names it, with the commands that free it.
#[tokio::test]
async fn a_day_of_telemetry_kept_past_its_retention_is_said() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let database = format!("ou_retention_{}", Uuid::new_v4().simple());
    let Some(admin) = client_on("default")? else {
        return Ok(());
    };
    admin
        .execute(&format!("CREATE DATABASE {database}"))
        .await?;
    let client = Arc::new(client_on(&database)?.ok_or("ClickHouse")?);
    let run = async {
        client
            .execute(
                "CREATE TABLE LogItemV3Local (time DateTime, body String) \
                 ENGINE = MergeTree PARTITION BY toYYYYMMDD(time) ORDER BY time",
            )
            .await?;
        // Sixty days ago, before the table had its TTL: no part of it carries one.
        let old = (Utc::now() - Duration::days(60)).format("%Y-%m-%d 12:00:00");
        client
            .execute(&format!(
                "INSERT INTO LogItemV3Local VALUES ('{old}', 'written before the TTL')"
            ))
            .await?;
        client
            .execute(
                "ALTER TABLE LogItemV3Local MODIFY TTL time + INTERVAL 15 DAY \
                 SETTINGS materialize_ttl_after_modify = 0",
            )
            .await?;
        // Yesterday: its rows expire fifteen days on, the retention the table shows.
        let recent = (Utc::now() - Duration::days(1)).format("%Y-%m-%d 12:00:00");
        client
            .execute(&format!(
                "INSERT INTO LogItemV3Local VALUES ('{recent}', 'kept within its retention')"
            ))
            .await?;

        let report = PgInstallationHealthFindings::new(pool.clone())
            .with_clickhouse(Arc::clone(&client))
            .with_clickhouse_cluster("oneuptime")
            .evaluate_detailed()
            .await;
        assert!(
            report
                .checked
                .iter()
                .any(|check| check == CLICKHOUSE_HEALTH_CHECK),
            "{:?}",
            report.unchecked
        );
        let found = report
            .findings
            .iter()
            .find(|finding| finding.id == "retention-not-applied")
            .ok_or_else(|| format!("the telemetry past its retention: {:?}", ids(&report)))?;
        assert_eq!(found.level, InstallationHealthLevel::Warn);
        let day = (Utc::now() - Duration::days(60))
            .format("%Y-%m-%d")
            .to_string();
        let partition = (Utc::now() - Duration::days(60))
            .format("%Y%m%d")
            .to_string();
        assert!(
            found
                .sentence
                .contains(", in these tables and partitions: Log "),
            "{}",
            found.sentence
        );
        assert!(
            found.sentence.contains(&format!(", {day}.")),
            "{}",
            found.sentence
        );
        assert!(
            found.fix_sentence.as_deref().is_some_and(|fix| fix.contains(&format!(
                "ALTER TABLE {database}.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '{partition}' SETTINGS max_partition_size_to_drop = 0"
            ))),
            "{:?}",
            found.fix_sentence
        );
        assert_eq!(
            found.guide_path.as_deref(),
            Some("/docs/self-hosted/clickhouse-disk#telemetry-past-its-retention")
        );
        Ok::<(), Box<dyn std::error::Error + Send + Sync>>(())
    };
    let result = run.await;
    admin.execute(&format!("DROP DATABASE {database}")).await?;
    result
}
