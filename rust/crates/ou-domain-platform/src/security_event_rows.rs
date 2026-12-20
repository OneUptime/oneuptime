//! What the security pipeline's own rows are filed under and kept for, as Node's
//! `OTelIngestService.telemetryServiceFromName` and `resolveTelemetryRetentionInDays` give them:
//! a service of the project named for what wrote them ("OneUptime Detections", "OneUptime Logs"),
//! made when the project has none, and the project's and that service's retention for security
//! events. Their rows go to `SecurityEventItemV1` with a time-ordered id, as every security event
//! row does (`buildSecurityEventDbRow`).

use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient,
    ClickHouseInsertSettings,
};
use ou_db_pg::Slug;
use ou_model_hooks::resource_feeds::write_discovered_line_in;
use ou_model_hooks::resource_rules::apply_rules_to_discovered_resource;
use ou_security::log_parsers::helpers::{fold_resource_id_observables, get_resource_id_match_key};
use ou_security::log_parsers::log_line::SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE;
use ou_telemetry::retention_edition::RetentionOverrides;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The days a security event is kept when neither its service nor its project says
/// (`HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS`).
pub const DEFAULT_RETENTION_IN_DAYS: i64 = 15;
/// A source time older than this is not kept: the row is stamped with when it was stored
/// (`MAX_SECURITY_EVENT_AGE_IN_DAYS`).
pub const MAX_SECURITY_EVENT_AGE_IN_DAYS: i64 = 366;
/// Nor one more than this ahead of now (`MAX_SECURITY_EVENT_FUTURE_SKEW_IN_MINUTES`).
pub const MAX_SECURITY_EVENT_FUTURE_SKEW_IN_MINUTES: i64 = 60;

const SERVICE_COLORS: [&str; 10] = [
    "#6366f1", "#d97706", "#0d9488", "#ec4899", "#65a30d", "#0284c7", "#ef4444", "#a855f7",
    "#16a34a", "#d946ef",
];

/// The service a pipeline's rows are filed under, and how long they are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryServiceMetadata {
    /// The service's id: the rows' `primaryEntityId`.
    pub service_id: Uuid,
    /// The rows' `primaryEntityType`.
    pub entity_type: &'static str,
    /// The days its security events are kept.
    pub retention_days: i64,
}

fn positive_days(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    let days = value.as_i64().or_else(|| {
        value
            .as_f64()
            .filter(|f| f.is_finite())
            .map(|f| f.trunc() as i64)
    })?;
    (days > 0).then_some(days)
}

fn pillar_default(config: Option<&Value>) -> Option<i64> {
    positive_days(config?.get("securityEvents")?.get("default"))
}

/// The days security events are kept, narrowest first: the service's security events default,
/// its days, the project's security events default, its days, then 15; held to the project's
/// most (`resolveTelemetryRetentionInDays` for `securityEvents`). The overrides count only while
/// the Enterprise feature `telemetry-retention` is active (`applyRetentionOverrideEdition`):
/// without it the events get the project's default.
pub fn security_events_retention_days(
    service_config: Option<&Value>,
    service_days: Option<i64>,
    project_config: Option<&Value>,
    project_days: Option<i64>,
    project_max_days: Option<i64>,
) -> i64 {
    let RetentionOverrides {
        resource_config: service_config,
        resource_days: service_days,
        project_config,
    } = RetentionOverrides {
        resource_config: service_config,
        resource_days: service_days,
        project_config,
    }
    .counted();
    let resolved = [
        pillar_default(service_config),
        service_days.filter(|d| *d > 0),
        pillar_default(project_config),
        project_days.filter(|d| *d > 0),
    ]
    .into_iter()
    .flatten()
    .next()
    .unwrap_or(DEFAULT_RETENTION_IN_DAYS);
    match project_max_days.filter(|m| *m > 0) {
        Some(max) => resolved.min(max),
        None => resolved,
    }
}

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
    let project = sqlx::query(
        r#"SELECT "defaultTelemetryRetentionInDays"::bigint AS "days", "telemetryRetentionConfig",
                  "maxTelemetryRetentionInDays"::bigint AS "maxDays"
           FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("The project's retention could not be read: {e}"))?;
    let days = |column: &str| {
        let row = project.as_ref()?;
        row.try_get::<Option<i64>, _>(column).ok().flatten()
    };
    let config = project.as_ref().and_then(|row| {
        row.try_get::<Option<Value>, _>("telemetryRetentionConfig")
            .ok()
            .flatten()
    });
    Ok(security_events_retention_days(
        service_config,
        service_days,
        config.as_ref(),
        days("days"),
        days("maxDays"),
    ))
}

/// Whether a row keeps `time`, or is stamped with when it is stored instead: a time older than
/// a year or more than an hour ahead is not kept (`isSecurityEventTimeKept`).
pub fn is_security_event_time_kept(time: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    let age_days = (now - time).num_days();
    let ahead_minutes = (time - now).num_seconds() as f64 / 60.0;
    age_days <= MAX_SECURITY_EVENT_AGE_IN_DAYS
        && ahead_minutes <= MAX_SECURITY_EVENT_FUTURE_SKEW_IN_MINUTES as f64
}

/// A row's `_id`: time-ordered, as Node's `ObjectID.generateTimeOrdered` makes them.
pub fn time_ordered_id() -> String {
    Uuid::now_v7().to_string()
}

/// When a row stored `now` for `retention_days` days is dropped, as ClickHouse keeps it.
pub fn retention_date(now: DateTime<Utc>, retention_days: i64) -> String {
    format_clickhouse_datetime(now + Duration::days(retention_days.max(1)))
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
        let result = match settings {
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
        };
        result.map_err(|e| format!("The security events could not be stored: {e}"))?;
    }
    Ok(())
}

/// A trace, span or session id longer than this is no id (`MAX_SECURITY_EVENT_TELEMETRY_ID_LENGTH`).
const MAX_SECURITY_EVENT_TELEMETRY_ID_LENGTH: usize = 128;

fn telemetry_id(value: Option<&String>) -> String {
    let id = value.map(|v| v.trim()).unwrap_or("");
    if id.chars().count() > MAX_SECURITY_EVENT_TELEMETRY_ID_LENGTH {
        String::new()
    } else {
        id.to_string()
    }
}

fn attribute_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A normalized security event as its `SecurityEventItemV1` row, stored `now` under `service`
/// (`buildSecurityEventDbRow`): a time older than a year or an hour ahead is replaced by when it
/// was stored, the original kept in `oneuptime.original_time`; the cloud resource attribute and
/// the observables' Azure resource IDs by their keys; ids of the trace, span and session trimmed.
pub fn build_security_event_row(
    event: &ou_security::normalized_event::NormalizedEvent,
    project_id: Uuid,
    service: &TelemetryServiceMetadata,
    now: DateTime<Utc>,
) -> Value {
    let mut attributes: Map<String, Value> = Map::new();
    for (key, value) in &event.attributes {
        attributes.insert(key.clone(), Value::String(attribute_text(value)));
    }
    let mut time = event.time;
    if !is_security_event_time_kept(time, now) {
        attributes.insert(
            "oneuptime.original_time".to_string(),
            Value::String(event.time.to_rfc3339()),
        );
        time = now;
    }
    if let Some(Value::String(resource)) = attributes.get(SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE) {
        let key = get_resource_id_match_key(resource);
        attributes.insert(
            SECURITY_LOG_CLOUD_RESOURCE_ATTRIBUTE.to_string(),
            Value::String(key),
        );
    }
    let mut keys: Vec<String> = attributes.keys().cloned().collect();
    keys.sort();
    let mut row = Map::new();
    row.insert("_id".into(), json!(time_ordered_id()));
    row.insert("createdAt".into(), json!(format_clickhouse_datetime(now)));
    row.insert("projectId".into(), json!(project_id.to_string()));
    row.insert(
        "primaryEntityId".into(),
        json!(service.service_id.to_string()),
    );
    row.insert("primaryEntityType".into(), json!(service.entity_type));
    row.insert("time".into(), json!(format_clickhouse_datetime64(time)));
    row.insert("eventUid".into(), json!(event.event_uid));
    row.insert("categoryUid".into(), json!(event.category_uid));
    row.insert("categoryName".into(), json!(event.category_name));
    row.insert("classUid".into(), json!(event.class_uid));
    row.insert("className".into(), json!(event.class_name));
    row.insert("activityName".into(), json!(event.activity_name));
    row.insert("severityId".into(), json!(event.severity_id));
    row.insert("severityName".into(), json!(event.severity_name));
    row.insert("statusName".into(), json!(event.status_name));
    row.insert("message".into(), json!(event.message));
    row.insert("vendorName".into(), json!(event.vendor_name));
    row.insert("productName".into(), json!(event.product_name));
    row.insert("ruleId".into(), json!(event.rule_id));
    row.insert("ruleName".into(), json!(event.rule_name));
    row.insert("mitreTactics".into(), json!(event.mitre_tactics));
    row.insert("mitreTechniques".into(), json!(event.mitre_techniques));
    row.insert("principalUser".into(), json!(event.principal_user));
    row.insert("principalHost".into(), json!(event.principal_host));
    row.insert("principalIp".into(), json!(event.principal_ip));
    row.insert("principalProcess".into(), json!(event.principal_process));
    row.insert("processName".into(), json!(event.process_name));
    row.insert("processPath".into(), json!(event.process_path));
    row.insert(
        "processCommandLine".into(),
        json!(event.process_command_line),
    );
    row.insert("parentProcessName".into(), json!(event.parent_process_name));
    row.insert("parentProcessPath".into(), json!(event.parent_process_path));
    row.insert(
        "parentProcessCommandLine".into(),
        json!(event.parent_process_command_line),
    );
    row.insert("targetUser".into(), json!(event.target_user));
    row.insert("targetHost".into(), json!(event.target_host));
    row.insert("targetIp".into(), json!(event.target_ip));
    row.insert("targetPort".into(), json!(event.target_port));
    row.insert("targetResource".into(), json!(event.target_resource));
    row.insert(
        "observables".into(),
        json!(fold_resource_id_observables(&event.observables)),
    );
    row.insert(
        "traceId".into(),
        json!(telemetry_id(event.trace_id.as_ref())),
    );
    row.insert("spanId".into(), json!(telemetry_id(event.span_id.as_ref())));
    row.insert(
        "sessionId".into(),
        json!(telemetry_id(event.session_id.as_ref())),
    );
    row.insert(
        "requestOutcome".into(),
        json!(event.request_outcome.clone().unwrap_or_default()),
    );
    row.insert("attributes".into(), Value::Object(attributes));
    row.insert("attributeKeys".into(), json!(keys));
    row.insert(
        "retentionDate".into(),
        json!(retention_date(now, service.retention_days)),
    );
    Value::Object(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Debug)]
    struct Lapsed;

    impl ou_db_pg::enterprise_features::EnterpriseFeatures for Lapsed {
        fn is_feature_active(&self, _feature: &str) -> bool {
            false
        }
    }

    #[test]
    fn without_telemetry_retention_security_events_get_the_projects_default() {
        let service = json!({ "securityEvents": { "default": 3 } });
        let project = json!({ "securityEvents": { "default": 4 } });
        ou_telemetry::retention_edition::install(Some(std::sync::Arc::new(Lapsed)));
        assert_eq!(
            security_events_retention_days(Some(&service), Some(5), Some(&project), Some(7), None),
            7
        );
        assert_eq!(
            security_events_retention_days(
                Some(&service),
                Some(5),
                Some(&project),
                Some(7),
                Some(6)
            ),
            6
        );
        ou_telemetry::retention_edition::install(None);
        assert_eq!(
            security_events_retention_days(Some(&service), Some(5), Some(&project), Some(7), None),
            3
        );
    }

    #[test]
    fn retention_is_the_narrowest_said_and_held_to_the_projects_most() {
        let service = json!({ "securityEvents": { "default": 9 } });
        let project = json!({ "securityEvents": { "default": 30 } });
        assert_eq!(
            security_events_retention_days(Some(&service), Some(5), Some(&project), Some(7), None),
            9
        );
        assert_eq!(
            security_events_retention_days(None, Some(5), Some(&project), Some(7), None),
            5
        );
        assert_eq!(
            security_events_retention_days(None, None, Some(&project), Some(7), Some(20)),
            20
        );
        assert_eq!(
            security_events_retention_days(None, None, None, None, None),
            15
        );
    }

    #[test]
    fn a_time_too_old_or_too_far_ahead_is_not_kept() {
        let now = Utc::now();
        assert!(is_security_event_time_kept(now - Duration::days(30), now));
        assert!(!is_security_event_time_kept(now - Duration::days(400), now));
        assert!(!is_security_event_time_kept(
            now + Duration::minutes(90),
            now
        ));
    }
}
