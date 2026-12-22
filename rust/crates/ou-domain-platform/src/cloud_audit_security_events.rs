//! Cloud Audit Logs (`CloudAuditSecurityEvents.ts`): turns the audit records a connected cloud
//! account's change read collects (`CloudConnectionLanes.runChanges`) into security events while
//! the project's "Cloud audit logs" `SecurityTelemetrySource` (`kind = 'cloud-audit'`) is on.
//!
//! - Uses the exact same parsers as "Your logs" (`cloudtrail`, `google_cloud_audit`,
//!   `azure_activity`) so the rule library's CloudTrail, Google Cloud, and Azure rules read the
//!   events verbatim.
//! - Stamps each event with `now` (when stored) so scheduled rules two minutes behind the clock
//!   see late-arriving cloud audit records, keeping the record's own time in
//!   `oneuptime.cloud.record_time`, the account/subscription/project in
//!   `oneuptime.cloud.account_id`, the connection in `oneuptime.cloud.connection_id`, and
//!   `oneuptime.security.log_source = "cloud-audit"`.
//! - Marks OneUptime's own AWS sessions (`oneuptime_aws_sessions::mark_security_events`),
//!   enriches with threat intel (`threat_intel::enricher::enrich_normalized_events`), stores
//!   shared-product records once under the product lock (`security_event_store_once`), screens
//!   against real-time detection rules (`ou_security_rules::real_time::screen`), and records the
//!   read outcome (or failure) on `SecurityTelemetrySource`.

use crate::security_event_rows::{
    build_security_event_row, insert_security_event_rows, insert_security_event_rows_sync,
    telemetry_service_from_name,
};
use crate::security_event_store_once::{split, store_new, SplitEvents};
use crate::threat_intel::enricher::enrich_normalized_events;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_db_ch::ClickHouseClient;
use ou_domain_core::cloud_reads::aws_changes::CloudAuditRecord;
use ou_domain_core::cloud_reads::lanes::{
    CloudAuditSink, CloudAuditStoreOutcome, StoreAuditRecords,
};
use ou_domain_core::cloud_reads::oneuptime_aws_sessions::mark_security_events;
use ou_security::log_parsers::azure_activity;
use ou_security::log_parsers::cloudtrail;
use ou_security::log_parsers::format::{
    SECURITY_LOG_FORMAT_ATTRIBUTE, SECURITY_LOG_SOURCE_ATTRIBUTE,
};
use ou_security::log_parsers::google_cloud_audit;
use ou_security::log_parsers::SecurityLogLine;
use ou_security::normalized_event::{NormalizedEvent, StoredTimeRange};
use ou_security::telemetry_signals::SecurityTelemetrySourceKind;
use ou_security_connectors::redaction::short_error_text;
use ou_security_rules::real_time;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

/// The record's own time, beside the time its event was stored
/// (`CLOUD_AUDIT_RECORD_TIME_ATTRIBUTE`).
pub const CLOUD_AUDIT_RECORD_TIME_ATTRIBUTE: &str = "oneuptime.cloud.record_time";
/// The AWS account, Google Cloud project, or Azure subscription the record is of
/// (`CLOUD_AUDIT_ACCOUNT_ATTRIBUTE`).
pub const CLOUD_AUDIT_ACCOUNT_ATTRIBUTE: &str = "oneuptime.cloud.account_id";
/// The cloud connection whose read brought it in (`CLOUD_AUDIT_CONNECTION_ATTRIBUTE`).
pub const CLOUD_AUDIT_CONNECTION_ATTRIBUTE: &str = "oneuptime.cloud.connection_id";
/// The most records one read is read for: past it, the newest are kept
/// (`CLOUD_AUDIT_MAX_RECORDS_PER_READ`).
pub const CLOUD_AUDIT_MAX_RECORDS_PER_READ: usize = 10_000;
/// Default ClickHouse cluster name (`CLICKHOUSE_CLUSTER_NAME`).
const DEFAULT_CLICKHOUSE_CLUSTER_NAME: &str = "oneuptime";

/// Returns the ID of `project_id`'s enabled `cloud-audit` `SecurityTelemetrySource`, or `None`
/// when turned off or unreadable (`CloudAuditSecurityEvents.findEnabledSource`).
pub async fn find_enabled_source(pool: &PgPool, project_id: Uuid) -> Option<Uuid> {
    let query = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id"
           FROM "SecurityTelemetrySource"
           WHERE "projectId" = $1
             AND "kind" = $2
             AND "isEnabled" = TRUE
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(SecurityTelemetrySourceKind::CloudAudit.as_str())
    .fetch_optional(pool)
    .await;

    match query {
        Ok(id) => id,
        Err(error) => {
            tracing::error!(
                project_id = %project_id,
                error = %error,
                "CloudAuditSecurityEvents: could not tell whether project reads its cloud audit logs."
            );
            None
        }
    }
}

/// Parses one read's raw cloud audit records into normalized security events stamped `now`
/// with the record's own time preserved in [`CLOUD_AUDIT_RECORD_TIME_ATTRIBUTE`]
/// (`CloudAuditSecurityEvents.parseRecords`). Records without a source `event_uid` are dropped
/// because they cannot be stored once.
pub fn parse_records(
    provider: &str,
    records: &[CloudAuditRecord],
    connection_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> Vec<NormalizedEvent> {
    let provider = provider.trim().to_lowercase();
    if !matches!(provider.as_str(), "aws" | "gcp" | "azure") {
        return Vec::new();
    }

    let mut events = Vec::new();
    let start = records
        .len()
        .saturating_sub(CLOUD_AUDIT_MAX_RECORDS_PER_READ);
    for record in &records[start..] {
        let Ok(body) = serde_json::to_string(&record.record) else {
            continue;
        };
        let parsed = match provider.as_str() {
            "aws" => cloudtrail::parse(&SecurityLogLine {
                body,
                time: now,
                ..SecurityLogLine::default()
            }),
            "gcp" => google_cloud_audit::parse(&SecurityLogLine {
                body,
                time: now,
                ..SecurityLogLine::default()
            }),
            "azure" => azure_activity::parse_cloud_audit_json(&body, now),
            _ => Vec::new(),
        };

        for mut event in parsed {
            if event.event_uid.is_empty() {
                continue;
            }
            let record_time = event.time;
            let has_own_time = record_time.timestamp_millis() != now.timestamp_millis();

            event.attributes.insert(
                SECURITY_LOG_SOURCE_ATTRIBUTE.to_owned(),
                Value::String(SecurityTelemetrySourceKind::CloudAudit.as_str().to_owned()),
            );
            event.attributes.insert(
                CLOUD_AUDIT_RECORD_TIME_ATTRIBUTE.to_owned(),
                Value::String(record_time.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
            event.attributes.insert(
                CLOUD_AUDIT_ACCOUNT_ATTRIBUTE.to_owned(),
                Value::String(record.account_id.clone()),
            );
            if let Some(connection_id) = connection_id {
                event.attributes.insert(
                    CLOUD_AUDIT_CONNECTION_ATTRIBUTE.to_owned(),
                    Value::String(connection_id.to_string()),
                );
            }

            event.time = now;
            event.stored_time_range = if has_own_time {
                StoredTimeRange::Between {
                    start_time: record_time,
                    end_time: now,
                }
            } else {
                StoredTimeRange::Anywhere
            };
            events.push(event);
        }
    }

    events
}

/// Stores normalized cloud audit events under `"OneUptime Cloud Audit Logs"`, marking
/// OneUptime's own AWS sessions, enriching with threat intel, deduplicating shared products
/// under the product lock, and screening against real-time detection rules
/// (`CloudAuditSecurityEvents.storeEvents`).
///
/// # Errors
///
/// When PostgreSQL cannot resolve the service or ClickHouse refuses dedupe/insert.
#[allow(clippy::too_many_arguments)]
pub async fn store_events(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    cluster: &str,
    cache: Option<&dyn CacheBackend>,
    valkey: Option<&ValkeyCacheBackend>,
    project_id: Uuid,
    mut events: Vec<NormalizedEvent>,
) -> Result<Vec<NormalizedEvent>, String> {
    let service = telemetry_service_from_name(
        pool,
        project_id,
        SecurityTelemetrySourceKind::CloudAudit.product_name(),
    )
    .await?;

    // A call OneUptime's own session made is marked as OneUptime's own (#10427).
    let _marked = mark_security_events(cache, &project_id.to_string(), &mut events).await;

    // Threat intel stamps its matches before the rows are built, as ingest does
    // (logs internally on ClickHouse read failures).
    let _enriched = enrich_normalized_events(clickhouse, project_id, &mut events).await;

    let SplitEvents { shared, rest } = split(events);
    let mut stored: Vec<NormalizedEvent> = Vec::new();
    let mut rows: Vec<Value> = Vec::new();

    if !rest.is_empty() {
        let now = Utc::now();
        let rest_rows: Vec<Value> = rest
            .iter()
            .map(|event| build_security_event_row(event, project_id, &service, now))
            .collect();
        insert_security_event_rows(clickhouse, &rest_rows).await?;
        rows.extend(rest_rows);
        stored.extend(rest);
    }

    for group in shared {
        let mut group_rows_out: Vec<Value> = Vec::new();
        let kept = store_new(clickhouse, cluster, valkey, project_id, group, |fresh| {
            let service = service.clone();
            let group_rows: Vec<Value> = {
                let now = Utc::now();
                fresh
                    .iter()
                    .map(|event| build_security_event_row(event, project_id, &service, now))
                    .collect()
            };
            group_rows_out = group_rows.clone();
            async move {
                // Seen by the next way to look, before the lock is released.
                insert_security_event_rows_sync(clickhouse, &group_rows).await
            }
        })
        .await?;
        if !kept.is_empty() {
            rows.extend(group_rows_out);
            stored.extend(kept);
        }
    }

    if !rows.is_empty() {
        let detections = real_time::screen(pool, project_id, &rows).await;
        tracing::debug!(
            %project_id,
            row_count = rows.len(),
            detections,
            "CloudAuditSecurityEvents: screened stored events against real-time detection rules."
        );
    }

    Ok(stored)
}

async fn record_read(
    pool: &PgPool,
    source_id: Uuid,
    outcome: &CloudAuditStoreOutcome,
    now: DateTime<Utc>,
) {
    let last_scan_result = json!({
        "recordsRead": outcome.records_read,
        "eventsFound": outcome.events_found,
        "bySignal": outcome.by_format,
    });
    let result = if outcome.events_found > 0 {
        sqlx::query(
            r#"UPDATE "SecurityTelemetrySource"
               SET "lastScannedAt" = $2,
                   "lastError" = NULL,
                   "lastScanResult" = $3,
                   "lastEventFoundAt" = $2,
                   "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(source_id)
        .bind(now)
        .bind(&last_scan_result)
        .execute(pool)
        .await
    } else {
        sqlx::query(
            r#"UPDATE "SecurityTelemetrySource"
               SET "lastScannedAt" = $2,
                   "lastError" = NULL,
                   "lastScanResult" = $3,
                   "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(source_id)
        .bind(now)
        .bind(&last_scan_result)
        .execute(pool)
        .await
    };

    if let Err(error) = result {
        tracing::error!(
            source_id = %source_id,
            error = %error,
            "CloudAuditSecurityEvents: could not record what a read found."
        );
    }
}

async fn record_failure(pool: &PgPool, source_id: Uuid, error: &str, now: DateTime<Utc>) {
    let message = short_error_text(error);
    if let Err(db_error) = sqlx::query(
        r#"UPDATE "SecurityTelemetrySource"
           SET "lastScannedAt" = $2,
               "lastError" = $3,
               "updatedAt" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(source_id)
    .bind(now)
    .bind(&message)
    .execute(pool)
    .await
    {
        tracing::error!(
            source_id = %source_id,
            error = %db_error,
            "CloudAuditSecurityEvents: could not record failure on source."
        );
    }
}

/// Stores one read's audit records as security events and updates the project's `cloud-audit`
/// `SecurityTelemetrySource` (`CloudAuditSecurityEvents.store`). Returns `Err` on failure (after
/// recording `lastError` on the source) so `run_changes` restores the change window cursor.
pub async fn store(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    cluster: &str,
    cache: Option<&dyn CacheBackend>,
    valkey: Option<&ValkeyCacheBackend>,
    request: StoreAuditRecords,
) -> Result<CloudAuditStoreOutcome, String> {
    let mut outcome = CloudAuditStoreOutcome {
        records_read: request.records.len(),
        events_found: 0,
        by_format: BTreeMap::new(),
    };

    let events = parse_records(
        &request.provider,
        &request.records,
        request.connection_id,
        request.now,
    );

    if !events.is_empty() {
        let Some(clickhouse) = clickhouse else {
            let error = "ClickHouse is not configured on this server.".to_owned();
            record_failure(pool, request.source_id, &error, request.now).await;
            return Err(error);
        };
        match store_events(
            pool,
            clickhouse,
            cluster,
            cache,
            valkey,
            request.project_id,
            events,
        )
        .await
        {
            Ok(stored) => {
                for event in &stored {
                    let format = event
                        .attributes
                        .get(SECURITY_LOG_FORMAT_ATTRIBUTE)
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    *outcome.by_format.entry(format).or_insert(0) += 1;
                }
                outcome.events_found = stored.len();
            }
            Err(error) => {
                record_failure(pool, request.source_id, &error, request.now).await;
                return Err(error);
            }
        }
    }

    record_read(pool, request.source_id, &outcome, request.now).await;
    Ok(outcome)
}

/// Production [`CloudAuditSink`] backed by PostgreSQL, ClickHouse, Valkey/cache, threat intel,
/// and real-time detection rules.
#[derive(Debug, Clone)]
pub struct PlatformCloudAuditSink {
    deps: ExecutorDeps,
}

impl PlatformCloudAuditSink {
    /// Creates a live [`CloudAuditSink`] wired to the server's datastores.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl CloudAuditSink for PlatformCloudAuditSink {
    async fn find_enabled_source(&self, project_id: Uuid) -> Option<Uuid> {
        find_enabled_source(&self.deps.pool, project_id).await
    }

    async fn store(&self, request: StoreAuditRecords) -> Result<CloudAuditStoreOutcome, String> {
        let cluster = self
            .deps
            .env
            .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
            .unwrap_or_else(|| DEFAULT_CLICKHOUSE_CLUSTER_NAME.to_owned());
        store(
            &self.deps.pool,
            self.deps.clickhouse.as_ref(),
            &cluster,
            Some(self.deps.cache.as_ref()),
            self.deps.valkey.as_deref(),
            request,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn parse_records_stamps_aws_azure_and_gcp_audit_records_and_drops_reads() {
        let now = Utc
            .with_ymd_and_hms(2026, 10, 30, 10, 15, 0)
            .single()
            .unwrap_or_else(Utc::now);
        let conn_id = Uuid::new_v4();

        // AWS: write + read-only + missing eventID
        let aws_records = vec![
            CloudAuditRecord {
                account_id: "123456789012".to_owned(),
                record: json!({
                    "eventID": "ct-write-1",
                    "eventTime": "2026-10-30T10:00:00Z",
                    "eventSource": "iam.amazonaws.com",
                    "eventName": "CreateAccessKey",
                    "awsRegion": "us-east-1",
                    "recipientAccountId": "123456789012",
                    "readOnly": false,
                    "sourceIPAddress": "203.0.113.7",
                    "userIdentity": { "type": "IAMUser", "userName": "alice" }
                }),
            },
            CloudAuditRecord {
                account_id: "123456789012".to_owned(),
                record: json!({
                    "eventID": "ct-read-1",
                    "eventTime": "2026-10-30T10:01:00Z",
                    "eventSource": "ec2.amazonaws.com",
                    "eventName": "DescribeInstances",
                    "awsRegion": "us-east-1",
                    "readOnly": true,
                    "userIdentity": { "type": "IAMUser", "userName": "alice" }
                }),
            },
            CloudAuditRecord {
                account_id: "123456789012".to_owned(),
                record: json!({
                    "eventTime": "2026-10-30T10:02:00Z",
                    "eventSource": "iam.amazonaws.com",
                    "eventName": "DeleteAccessKey",
                    "awsRegion": "us-east-1",
                    "readOnly": false,
                    "userIdentity": { "type": "IAMUser", "userName": "alice" }
                }),
            },
        ];
        let aws_events = parse_records("aws", &aws_records, Some(conn_id), now);
        assert_eq!(aws_events.len(), 1);
        let ev = &aws_events[0];
        assert_eq!(ev.event_uid, "cloudtrail:ct-write-1");
        assert_eq!(ev.time, now);
        assert_eq!(
            ev.attributes.get(SECURITY_LOG_SOURCE_ATTRIBUTE),
            Some(&Value::from("cloud-audit"))
        );
        assert_eq!(
            ev.attributes.get(CLOUD_AUDIT_RECORD_TIME_ATTRIBUTE),
            Some(&Value::from("2026-10-30T10:00:00.000Z"))
        );
        assert_eq!(
            ev.attributes.get(CLOUD_AUDIT_ACCOUNT_ATTRIBUTE),
            Some(&Value::from("123456789012"))
        );
        assert_eq!(
            ev.attributes.get(CLOUD_AUDIT_CONNECTION_ATTRIBUTE),
            Some(&Value::from(conn_id.to_string()))
        );
        assert!(matches!(
            ev.stored_time_range,
            StoredTimeRange::Between { end_time, .. } if end_time == now
        ));

        // Azure REST API record (with alphabetized localizedValue before value!)
        let azure_records = vec![CloudAuditRecord {
            account_id: "sub-1".to_owned(),
            record: json!({
                "eventDataId": "az-evt-1",
                "correlationId": "corr-1",
                "eventTimestamp": "2026-10-30T10:05:00Z",
                "category": { "localizedValue": "Administrative", "value": "Administrative" },
                "operationName": { "value": "Microsoft.Authorization/roleAssignments/write" },
                "status": { "value": "Succeeded" },
                "caller": "alice@contoso.example",
                "resourceId": "/subscriptions/11111111-2222-3333-4444-555555555555"
            }),
        }];
        let az_events = parse_records("azure", &azure_records, Some(conn_id), now);
        assert_eq!(az_events.len(), 1);
        assert!(az_events[0].event_uid.starts_with("azure-activity:"));
        assert_eq!(
            az_events[0].event_uid_aliases,
            vec!["azure-activity:az-evt-1"]
        );
        assert_eq!(
            az_events[0].attributes.get(CLOUD_AUDIT_ACCOUNT_ATTRIBUTE),
            Some(&Value::from("sub-1"))
        );

        // GCP Admin Activity record
        let gcp_records = vec![CloudAuditRecord {
            account_id: "acme-prod".to_owned(),
            record: json!({
                "insertId": "gcp-1",
                "timestamp": "2026-10-30T10:06:00Z",
                "logName": "projects/acme-prod/logs/cloudaudit.googleapis.com%2Factivity",
                "protoPayload": {
                    "@type": "type.googleapis.com/google.cloud.audit.AuditLog",
                    "serviceName": "iam.googleapis.com",
                    "methodName": "google.iam.admin.v1.CreateServiceAccountKey",
                    "authenticationInfo": { "principalEmail": "bob@acme.example" }
                }
            }),
        }];
        let gcp_events = parse_records("gcp", &gcp_records, None, now);
        assert_eq!(gcp_events.len(), 1);
        assert_eq!(gcp_events[0].event_uid, "gcp-audit:gcp-1");
        assert!(!gcp_events[0]
            .attributes
            .contains_key(CLOUD_AUDIT_CONNECTION_ATTRIBUTE));
    }

    #[tokio::test]
    async fn store_propagates_error_when_clickhouse_is_missing_for_parsed_events(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = Uuid::new_v4();
        let source_id = Uuid::new_v4();
        let now = Utc::now();
        let req = StoreAuditRecords {
            project_id,
            source_id,
            connection_id: None,
            provider: "aws".to_owned(),
            records: vec![CloudAuditRecord {
                account_id: "123456789012".to_owned(),
                record: json!({
                    "eventID": "ct-err-1",
                    "eventTime": "2026-10-30T10:00:00Z",
                    "eventSource": "iam.amazonaws.com",
                    "eventName": "CreateAccessKey",
                    "awsRegion": "us-east-1",
                    "recipientAccountId": "123456789012",
                    "readOnly": false,
                    "userIdentity": { "type": "IAMUser", "userName": "alice" }
                }),
            }],
            now,
        };
        let err = store(&pool, None, "", None, None, req)
            .await
            .err()
            .ok_or("expected error when ClickHouse is absent")?;
        assert!(
            err.contains("ClickHouse is not configured"),
            "unexpected error: {err}"
        );
        pool.close().await;
        Ok(())
    }
}
