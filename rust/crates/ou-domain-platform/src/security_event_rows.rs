//! What the security pipeline's own rows are filed under and kept for, as Node's
//! `OTelIngestService.telemetryServiceFromName` and `resolveTelemetryRetentionInDays` give them:
//! a service of the project named for what wrote them ("OneUptime Detections", "OneUptime Logs"),
//! made when the project has none, and the project's and that service's retention for security
//! events. Their rows go to `SecurityEventItemV1` with a time-ordered id, as every security event
//! row does (`buildSecurityEventDbRow`).

use ou_db_ch::insert_refusals::of_kept_rows;
use ou_db_ch::{ClickHouseClient, ClickHouseInsertSettings};
use ou_telemetry::project_retention::ProjectRetention;
use ou_telemetry::service_resolution::PgTelemetryServiceStore;
use ou_telemetry::TelemetryPillar;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

pub use ou_telemetry::security_event_rows::{
    build_security_event_row, is_security_event_time_kept, retention_date, time_ordered_id,
    TelemetryServiceMetadata,
};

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
