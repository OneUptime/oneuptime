//! What the security pipeline's own rows are filed under and kept for, as Node's
//! `OTelIngestService.telemetryServiceFromName` and `resolveTelemetryRetentionInDays` give them:
//! a service of the project named for what wrote them ("OneUptime Detections", "OneUptime Logs"),
//! made when the project has none, and the project's and that service's retention for security
//! events. Their rows go to `SecurityEventItemV1` with a time-ordered id, as every security event
//! row does (`buildSecurityEventDbRow`).

use chrono::Utc;
use ou_db_ch::insert_refusals::of_kept_rows;
use ou_db_ch::{ClickHouseClient, ClickHouseInsertSettings};
use ou_db_pg::{announce_insert, Slug};
use ou_model_hooks::resource_feeds::write_discovered_line_in;
use ou_model_hooks::resource_rules::apply_rules_to_discovered_resource;
use ou_telemetry::project_retention::ProjectRetention;
use ou_telemetry::TelemetryPillar;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

pub use ou_telemetry::security_event_rows::{
    build_security_event_row, is_security_event_time_kept, retention_date, time_ordered_id,
    TelemetryServiceMetadata,
};

const SERVICE_COLORS: [&str; 10] = [
    "#6366f1", "#d97706", "#0d9488", "#ec4899", "#65a30d", "#0284c7", "#ef4444", "#a855f7",
    "#16a34a", "#d946ef",
];

/// The project's service named `name`, made when there is none, with its retention for
/// security events (`telemetryServiceFromName`).
///
/// # Errors
///
/// When PostgreSQL cannot be read or written.
pub async fn telemetry_service_from_name(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
) -> Result<TelemetryServiceMetadata, String> {
    let lowered = name.to_lowercase();
    let mut found = sqlx::query(
        r#"SELECT "_id", "retainTelemetryDataForDays"::bigint AS "days", "telemetryRetentionConfig"
           FROM "Service"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER("telemetryServiceName") = $2
           ORDER BY "createdAt" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .bind(&lowered)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("The service {name} could not be read: {e}"))?;
    if found.is_none() {
        found = sqlx::query(
            r#"SELECT "_id", "retainTelemetryDataForDays"::bigint AS "days", "telemetryRetentionConfig"
               FROM "Service"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "telemetryServiceName" IS NULL
                 AND LOWER("name") = $2
               ORDER BY "createdAt" ASC LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&lowered)
        .fetch_optional(pool)
        .await
        .map_err(|e| format!("The service {name} could not be read: {e}"))?;
    }
    let row = match found {
        Some(row) => row,
        None => {
            let color_index = usize::try_from(Utc::now().timestamp_subsec_nanos()).unwrap_or(0)
                % SERVICE_COLORS.len();
            let made = sqlx::query(
                r#"INSERT INTO "Service" ("projectId", "name", "slug", "description",
                       "telemetryServiceName", "serviceColor", "version", "createdByActorType")
                   VALUES ($1, $2, $3, $2, $2, $4, 1, 'System')
                   RETURNING "_id", "retainTelemetryDataForDays"::bigint AS "days", "telemetryRetentionConfig""#,
            )
            .bind(project_id)
            .bind(name)
            .bind(Slug::get_slug(name, Some(100)))
            .bind(SERVICE_COLORS[color_index])
            .fetch_one(pool)
            .await
            .map_err(|e| format!("The service {name} could not be made: {e}"))?;
            if let Ok(id) = made.try_get::<Uuid, _>("_id") {
                // Its feed says how it came, as `ServiceService` wrote it for ingest, and its
                // project's label and owner rules are applied (`onCreateSuccess`).
                let record = id.to_string();
                write_discovered_line_in(pool, "Service", &record).await;
                apply_rules_to_discovered_resource(
                    pool,
                    "Service",
                    &project_id.to_string(),
                    &record,
                )
                .await;
                announce_insert("Service", &[id]).await;
            }
            made
        }
    };
    let service_id: Uuid = row
        .try_get("_id")
        .map_err(|e| format!("The service {name} has no id: {e}"))?;
    let service_days: Option<i64> = row.try_get("days").ok().flatten();
    let service_config: Option<Value> = row.try_get("telemetryRetentionConfig").ok().flatten();
    Ok(TelemetryServiceMetadata {
        service_id,
        entity_type: "OpenTelemetry",
        retention_days: retention_days_of(pool, project_id, service_config.as_ref(), service_days)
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
