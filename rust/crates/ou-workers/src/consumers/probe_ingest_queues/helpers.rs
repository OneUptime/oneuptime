//! Probe ingest target types, status resolvers, and XCP-ng helpers.

use super::*;
use crate::cron::HandlerError;
use crate::executors::support::TelemetryImporter;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_model_hooks::packet_capture::{self};
use ou_model_hooks::xcp_ng_events::{normalize_pool_identifier, XcpNgProbeEventsQueue};
use serde_json::{json, Value};
use uuid::Uuid;

const API_TOKEN_EXPIRED_MESSAGE: &str = "The API token expired. Create a new one for the read-only user in Xen Orchestra and save it here. Metrics keep coming; alarms and backups need the token.";

pub(super) struct ConnectionTestTarget {
    pub(super) table: &'static str,
    pub(super) id_field: &'static str,
    pub(super) id_field_alias: Option<&'static str>,
    pub(super) identity_col: Option<&'static str>,
    pub(super) identity_field: Option<&'static str>,
    pub(super) secret_cols: &'static [&'static str],
}

/// Maps a failure `errorCode` to its canonical product collection status (`#14427`).
pub(super) fn failure_status_from_error_code(error_code: Option<&str>) -> &'static str {
    match error_code.map(str::trim) {
        Some("AuthenticationFailed") => "AuthFailed",
        Some(
            "HostKeyUntrusted" | "HostKeyChanged" | "CertificateUntrusted" | "CertificateChanged",
        ) => "UntrustedIdentity",
        _ => "Failed",
    }
}

/// Resolves the canonical product collection status (`Succeeded` / `Failed` /
/// `AuthFailed` / `UntrustedIdentity` / `PartiallySucceeded`) and whether the
/// collection counts as a successful run (`#14427`).
pub fn resolve_agentless_collection_status(
    kind: ProbeIngestQueueKind,
    collection: &Value,
) -> (&'static str, bool) {
    let error_code = collection.get("errorCode").and_then(Value::as_str);
    let explicit = collection
        .get("status")
        .or_else(|| collection.get("collectionStatus"))
        .and_then(Value::as_str)
        .map(str::trim);

    match explicit {
        Some("Succeeded" | "Healthy") => return ("Succeeded", true),
        Some("PartiallySucceeded" | "Partly succeeded") => return ("PartiallySucceeded", true),
        Some("AuthFailed") => return ("AuthFailed", false),
        Some("UntrustedIdentity") => return ("UntrustedIdentity", false),
        Some("Failed" | "Error") => {
            let status = if kind == ProbeIngestQueueKind::HostCollection {
                failure_status_from_error_code(error_code)
            } else {
                "Failed"
            };
            return (status, false);
        }
        _ => {}
    }

    if collection.get("succeeded").and_then(Value::as_bool) == Some(true) {
        return ("Succeeded", true);
    }

    if kind == ProbeIngestQueueKind::HostCollection {
        (failure_status_from_error_code(error_code), false)
    } else {
        ("Failed", false)
    }
}

pub(super) fn parse_uuid_field(obj: &Value, field: &str) -> Option<Uuid> {
    obj.get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .and_then(|s| Uuid::parse_str(s).ok())
}

/// The address `value` names, when it is one of `https://`.
pub(super) fn https_address(value: &str) -> Option<&str> {
    let address = value.trim();
    let scheme = address.get(.."https://".len())?;
    scheme.eq_ignore_ascii_case("https://").then_some(address)
}

pub(super) fn clip_chars(raw: &str, max: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max {
        trimmed.to_string()
    } else {
        trimmed.chars().take(max).collect()
    }
}

/// Counts packet records inside a standard libpcap (magic `0xa1b2c3d4` / `0xd4c3b2a1` /
/// nanosecond variants) buffer. Returns 0 if the buffer is not a classic libpcap file.
pub fn count_pcap_packets(bytes: &[u8]) -> usize {
    packet_capture::inspect_pcap(bytes).packet_count
}

pub(super) fn extract_xcp_ng_token_expires_at(payload: &Value) -> Option<DateTime<Utc>> {
    let raw = payload
        .get("summary")
        .and_then(|s| s.get("apiToken"))
        .and_then(|t| t.get("expiresAt"))
        .or_else(|| payload.get("apiToken").and_then(|t| t.get("expiresAt")))
        .or_else(|| payload.get("apiTokenExpiresAt"))?;
    if let Some(s) = raw.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }
        return DateTime::parse_from_rfc3339(trimmed)
            .ok()
            .map(|dt| dt.with_timezone(&Utc));
    }
    if let Some(n) = raw.as_i64() {
        if n > 1_000_000_000_000 {
            return DateTime::<Utc>::from_timestamp_millis(n);
        }
        if n > 0 {
            return DateTime::<Utc>::from_timestamp(n, 0);
        }
    }
    None
}

/// The summary of an XCP-ng collection, or of a test with the saved token. Xen Orchestra forgets a
/// token as it expires and refuses it like a wrong one: when the saved one was to expire says which
/// it is.
pub(super) fn with_an_expired_token_named(
    mut summary: Value,
    expires_at: Option<DateTime<Utc>>,
) -> Value {
    let is_expired = expires_at.is_some_and(|at| at <= Utc::now());
    if let Some(token) = summary.get_mut("apiToken").and_then(Value::as_object_mut) {
        if is_expired && token.get("errorCode").and_then(Value::as_str) == Some("TokenRejected") {
            token.insert("errorCode".to_string(), json!("TokenExpired"));
            token.insert("errorMessage".to_string(), json!(API_TOKEN_EXPIRED_MESSAGE));
        }
    }
    summary
}

/// Persists the `apiTokenExpiresAt` that a collection of the connection's own probe read,
/// and clears `apiTokenExpiryWarnedAt` whenever the token was renewed (new expiry >
/// stored expiry): people are told of the new one in its turn.
pub(super) async fn record_xcp_ng_token_expiry_in_pg(
    pool: &sqlx::PgPool,
    connection_id: Uuid,
    reported_expires_at: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let existing: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(
        r#"SELECT "apiTokenExpiresAt"
           FROM "XcpNgConnection"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .fetch_optional(pool)
    .await?;

    let Some(stored_expires_at) = existing else {
        return Ok(false);
    };

    let renewed = match stored_expires_at {
        Some(prev) => reported_expires_at > prev,
        None => true,
    };

    if renewed {
        sqlx::query(
            r#"UPDATE "XcpNgConnection"
               SET "apiTokenExpiresAt" = $2,
                   "apiTokenExpiryWarnedAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(reported_expires_at)
        .execute(pool)
        .await?;
    } else {
        sqlx::query(
            r#"UPDATE "XcpNgConnection"
               SET "apiTokenExpiresAt" = $2,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(reported_expires_at)
        .execute(pool)
        .await?;
    }
    Ok(true)
}

pub(super) struct XcpNgTelemetryImporterQueue<'a> {
    pub(super) importer: Option<&'a dyn TelemetryImporter>,
    pub(super) source_id: String,
}

#[async_trait]
impl XcpNgProbeEventsQueue for XcpNgTelemetryImporterQueue<'_> {
    async fn queue_logs(&self, project_id: Uuid, resource_logs: &[Value]) -> Result<(), String> {
        let Some(importer) = self.importer else {
            return Err(
                "XCP-ng event logs were not queued: telemetry importer is not configured"
                    .to_string(),
            );
        };
        importer
            .import_logs(
                project_id,
                &self.source_id,
                &json!({ "resourceLogs": resource_logs }),
            )
            .await
            .map(|_| ())
    }

    async fn queue_metrics(
        &self,
        project_id: Uuid,
        resource_metrics: &[Value],
    ) -> Result<(), String> {
        let Some(importer) = self.importer else {
            return Err(
                "XCP-ng derived metrics were not queued: telemetry importer is not configured"
                    .to_string(),
            );
        };
        importer
            .import_metrics(
                project_id,
                &self.source_id,
                &json!({ "resourceMetrics": resource_metrics }),
            )
            .await
            .map(|_| ())
    }
}

pub(super) fn sanitize_xcp_ng_pool_hosts(value: Option<&Value>) -> Option<Value> {
    let entries = value?.as_array()?;
    let mut hosts = Vec::new();
    for entry in entries.iter().take(128) {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let uuid = obj
            .get("uuid")
            .and_then(Value::as_str)
            .map(normalize_pool_identifier)
            .unwrap_or_default();
        let address = obj
            .get("address")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| clip_chars(s, 255));
        let Some(address) = address else {
            continue;
        };
        if uuid.is_empty() {
            continue;
        }
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .map(|s| clip_chars(s, 100))
            .unwrap_or_default();
        let fingerprint = obj
            .get("certificateFingerprint")
            .and_then(Value::as_str)
            .map(str::trim)
            .map(|s| clip_chars(s, 100))
            .unwrap_or_default();
        let is_master = obj
            .get("isMaster")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        hosts.push(json!({
            "uuid": uuid,
            "name": name,
            "address": address,
            "certificateFingerprint": fingerprint,
            "isMaster": is_master,
        }));
    }
    (!hosts.is_empty()).then_some(Value::Array(hosts))
}

pub(super) fn sanitize_xcp_ng_watermark(value: Option<&Value>) -> Option<Value> {
    let obj = value?.as_object()?;
    let read_until_raw = obj.get("readUntil").and_then(Value::as_str)?;
    let parsed = DateTime::parse_from_rfc3339(read_until_raw.trim())
        .ok()?
        .with_timezone(&Utc);
    let uuids: Vec<String> = obj
        .get("uuidsAtReadUntil")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 64)
                .take(500)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Some(json!({
        "readUntil": parsed.to_rfc3339_opts(SecondsFormat::Millis, true),
        "uuidsAtReadUntil": uuids,
    }))
}

pub(super) async fn append_xcp_ng_connection_warnings(
    pool: &sqlx::PgPool,
    connection_id: Uuid,
    new_warnings: &[String],
) -> Result<(), sqlx::Error> {
    if new_warnings.is_empty() {
        return Ok(());
    }
    let existing: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "collectionSummary"
           FROM "XcpNgConnection"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .fetch_optional(pool)
    .await?;

    let Some(Some(mut summary)) = existing else {
        return Ok(());
    };
    let Some(summary_obj) = summary.as_object_mut() else {
        return Ok(());
    };
    let mut warnings: Vec<String> = summary_obj
        .get("warnings")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    for warning in new_warnings {
        if !warnings.contains(warning) {
            warnings.push(warning.clone());
        }
    }
    warnings.truncate(40);
    summary_obj.insert("warnings".to_string(), json!(warnings));

    sqlx::query(
        r#"UPDATE "XcpNgConnection"
           SET "collectionSummary" = $2,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .bind(summary)
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) fn db_err(err: sqlx::Error) -> HandlerError {
    HandlerError::Failed(err.to_string())
}
