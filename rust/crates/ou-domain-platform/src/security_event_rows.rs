//! What the security pipeline's own rows are filed under and kept for, as Node's
//! `OTelIngestService.telemetryServiceFromName` and `resolveTelemetryRetentionInDays` give them:
//! a service of the project named for what wrote them ("OneUptime Detections", "OneUptime Logs"),
//! made when the project has none, and the project's and that service's retention for security
//! events. Their rows go to `SecurityEventItemV1` with a time-ordered id, as every security event
//! row does (`buildSecurityEventDbRow`).

use chrono::Utc;
use ou_db_ch::insert_partitions::first_recent_day;
use ou_db_ch::insert_refusals::of_kept_rows;
use ou_db_ch::{ClickHouseClient, ClickHouseInsertSettings};
use ou_telemetry::project_retention::ProjectRetention;
use ou_telemetry::service_resolution::PgTelemetryServiceStore;
use ou_telemetry::TelemetryPillar;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashSet;
use tokio::sync::{Mutex, MutexGuard};
use uuid::Uuid;

pub use ou_telemetry::security_event_rows::{
    build_security_event_row, is_security_event_time_kept, retention_date, time_ordered_id,
    TelemetryServiceMetadata,
};

/// Events of more days long past than this are a history.
const FEW_PAST_DAYS: usize = 30;

/// Held while the events of a history are written.
static WRITES_A_HISTORY: Mutex<()> = Mutex::const_new(());

/// Waits until no other history is written, when `rows` are the events of one. The answer is held
/// while they are written.
///
/// An event keeps the time that its log line or another product says, and ClickHouse keeps the
/// events of each day in parts of their own. The scans of many projects, each with events of every
/// day of a year, would make more parts at once than it merges, until it takes no more rows from
/// anyone. One after the other they make no more than one of them does. Recent events wait for
/// nobody.
pub(crate) async fn turn_to_write(rows: &[Value]) -> Option<MutexGuard<'static, ()>> {
    let recent = first_recent_day(Utc::now());
    let days = rows
        .iter()
        .filter_map(|row| row.get("time")?.as_str()?.get(..recent.len()));
    let past_days: HashSet<&str> = days.filter(|day| *day < recent.as_str()).collect();
    if past_days.len() <= FEW_PAST_DAYS {
        return None;
    }
    Some(WRITES_A_HISTORY.lock().await)
}

/// The project's service named `name`, made when there is none, with its retention for
/// security events (`telemetryServiceFromName`). Asked for when it has events to be written, so
/// it is seen now, and in the project's inventory.
///
/// # Errors
///
/// When PostgreSQL cannot be read or written.
pub async fn telemetry_service_from_name(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
) -> Result<TelemetryServiceMetadata, String> {
    let service = PgTelemetryServiceStore::new(pool.clone())
        .service_seen_by_name(&project_id.to_string(), name)
        .await
        .map_err(|e| format!("The service {name} could not be found or made: {e}"))?;
    Ok(TelemetryServiceMetadata {
        service_id: Uuid::parse_str(&service.service_id)
            .map_err(|e| format!("The service {name} has no id: {e}"))?,
        entity_type: "OpenTelemetry",
        retention_days: retention_days_of(
            pool,
            project_id,
            service.telemetry_retention_config.as_ref(),
            service.retain_telemetry_data_for_days,
        )
        .await?,
    })
}

/// The days a project keeps security events no service of its own keeps otherwise
/// (`SecurityEventRetention.getRetentionInDays`).
///
/// # Errors
///
/// When PostgreSQL cannot be read.
pub async fn project_retention_days(pool: &PgPool, project_id: Uuid) -> Result<i64, String> {
    retention_days_of(pool, project_id, None, None).await
}

async fn retention_days_of(
    pool: &PgPool,
    project_id: Uuid,
    service_config: Option<&Value>,
    service_days: Option<i64>,
) -> Result<i64, String> {
    let project = ProjectRetention::read(pool, project_id)
        .await
        .map_err(|e| format!("The project's retention could not be read: {e}"))?;
    Ok(project.days_of(
        TelemetryPillar::SecurityEvents,
        service_config,
        service_days,
    ))
}

/// Writes `rows` to `SecurityEventItemV1`, a thousand at a time.
///
/// # Errors
///
/// When ClickHouse refuses them.
pub async fn insert_security_event_rows(
    clickhouse: &ClickHouseClient,
    rows: &[Value],
) -> Result<(), String> {
    insert_security_event_rows_with_settings(clickhouse, rows, None).await
}

/// Writes `rows` to `SecurityEventItemV1` synchronously (`async_insert = 0`,
/// `insert_distributed_sync = 1`), so a concurrent reader waiting on the product lock sees them
/// immediately before the lock is released (`SecurityEventStoreOnce`).
///
/// # Errors
///
/// When ClickHouse refuses them.
pub async fn insert_security_event_rows_sync(
    clickhouse: &ClickHouseClient,
    rows: &[Value],
) -> Result<(), String> {
    let settings = ClickHouseInsertSettings::default()
        .synchronous()
        .with_additional("insert_distributed_sync", "1");
    insert_security_event_rows_with_settings(clickhouse, rows, Some(&settings)).await
}

async fn insert_security_event_rows_with_settings(
    clickhouse: &ClickHouseClient,
    rows: &[Value],
    settings: Option<&ClickHouseInsertSettings>,
) -> Result<(), String> {
    for chunk in rows.chunks(1000) {
        let mut body = String::new();
        for row in chunk {
            body.push_str(&row.to_string());
            body.push('\n');
        }
        let _turn = turn_to_write(chunk).await;
        // Each scan reads what it did not store again.
        let stored = of_kept_rows(async {
            match settings {
                Some(settings) => {
                    clickhouse
                        .insert_json_each_row_bytes_with_settings(
                            "SecurityEventItemV1",
                            body.as_bytes(),
                            settings,
                        )
                        .await
                }
                None => {
                    clickhouse
                        .insert_json_each_row_bytes("SecurityEventItemV1", body.as_bytes())
                        .await
                }
            }
        });
        stored
            .await
            .map_err(|e| format!("The security events could not be stored: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use chrono::TimeDelta;
    use ou_db_ch::{format_clickhouse_datetime64, ClickHouseConfig};
    use serde_json::json;
    use std::error::Error;
    use std::future::Future;
    use std::time::Duration;
    use tokio::time::timeout;

    /// Writing a history with `write` waits while another is written, and recent events do not.
    pub(crate) async fn histories_are_written_one_after_the_other<Writing>(
        write: impl Fn(ClickHouseClient, Vec<Value>) -> Writing,
    ) -> Result<(), Box<dyn Error>>
    where
        Writing: Future<Output = Result<(), String>>,
    {
        let of_days = |days: i64| -> Vec<Value> {
            let times = (0..days).map(|ago| Utc::now() - TimeDelta::days(ago));
            times
                .map(|time| json!({ "time": format_clickhouse_datetime64(time) }))
                .collect()
        };
        // Nothing listens there: what has its turn is refused.
        let nowhere = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
        let write_days = |days: i64| write(nowhere.clone(), of_days(days));
        let is_held = Duration::from_millis(300);
        let in_time = Duration::from_secs(30);

        let another = turn_to_write(&of_days(366)).await;
        assert!(another.is_some());
        assert!(timeout(is_held, write_days(366)).await.is_err());
        assert!(timeout(in_time, write_days(30)).await?.is_err());
        drop(another);
        assert!(timeout(in_time, write_days(366)).await?.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn the_histories_of_several_projects_are_written_one_after_the_other(
    ) -> Result<(), Box<dyn Error>> {
        histories_are_written_one_after_the_other(|clickhouse, rows| async move {
            insert_security_event_rows(&clickhouse, &rows).await
        })
        .await?;
        histories_are_written_one_after_the_other(|clickhouse, rows| async move {
            insert_security_event_rows_sync(&clickhouse, &rows).await
        })
        .await
    }
}
