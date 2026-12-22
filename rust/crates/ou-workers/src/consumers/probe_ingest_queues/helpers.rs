//! Probe ingest target types, status resolvers, finding extractors, and XCP-ng helpers.

use super::*;
use crate::cron::HandlerError;
use crate::executors::support::TelemetryImporter;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_model_hooks::packet_capture::{self};
use ou_model_hooks::xcp_ng_events::{normalize_pool_identifier, XcpNgProbeEventsQueue};
use serde_json::{json, Value};
use uuid::Uuid;

pub(super) struct CollectionTarget {
    pub(super) table: &'static str,
    pub(super) id_field: &'static str,
    pub(super) error_col: &'static str,
}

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

/// Resolves the canonical product status (`Succeeded` / `Failed` / `AuthFailed` /
/// `UntrustedIdentity` / `PartiallySucceeded`) for Data Security and Data Observability
/// probe results (`#14427`, `#14262`).
pub fn resolve_data_probe_status(payload: &Value) -> (&'static str, bool) {
    let inner = payload.get("result").filter(|v| v.is_object());
    let error_code = payload
        .get("errorCode")
        .or_else(|| inner.and_then(|r| r.get("errorCode")))
        .and_then(Value::as_str);
    let explicit = payload
        .get("status")
        .or_else(|| payload.get("tableHealthStatus"))
        .or_else(|| payload.get("contentScanStatus"))
        .or_else(|| {
            inner.and_then(|r| {
                r.get("status")
                    .or_else(|| r.get("tableHealthStatus"))
                    .or_else(|| r.get("contentScanStatus"))
            })
        })
        .and_then(Value::as_str)
        .map(str::trim);

    match explicit {
        Some("Succeeded" | "Healthy" | "Completed") => return ("Succeeded", true),
        Some("PartiallySucceeded" | "Partly succeeded") => return ("PartiallySucceeded", true),
        Some("AuthFailed") => return ("AuthFailed", false),
        Some("UntrustedIdentity") => return ("UntrustedIdentity", false),
        Some("Failed" | "Error") => return (failure_status_from_error_code(error_code), false),
        _ => {}
    }

    let has_error = payload
        .get("error")
        .or_else(|| payload.get("errorMessage"))
        .or_else(|| inner.and_then(|r| r.get("error").or_else(|| r.get("errorMessage"))))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if has_error {
        return (failure_status_from_error_code(error_code), false);
    }

    match payload
        .get("succeeded")
        .or_else(|| inner.and_then(|r| r.get("succeeded")))
        .and_then(Value::as_bool)
    {
        Some(true) => return ("Succeeded", true),
        Some(false) => return (failure_status_from_error_code(error_code), false),
        None => {}
    }

    if payload.get("snapshot").is_some_and(Value::is_object) {
        return ("Succeeded", true);
    }

    if let Some(res) = inner {
        if res.get("locations").is_some_and(Value::is_array)
            || res.get("tables").is_some_and(Value::is_array)
            || res.get("objectsRead").is_some_and(Value::is_number)
            || res.get("snapshot").is_some_and(Value::is_object)
        {
            return ("Succeeded", true);
        }
    }

    (failure_status_from_error_code(error_code), false)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ExtractedDataSecurityFinding {
    pub(super) location: String,
    pub(super) location_kind: String,
    pub(super) data_type_id: String,
    pub(super) data_category: String,
    pub(super) data_type_name: String,
    pub(super) finding_key: String,
}

pub(super) fn extract_data_security_findings(body: &Value) -> Vec<ExtractedDataSecurityFinding> {
    let result = body.get("result").filter(|v| v.is_object()).unwrap_or(body);

    if let Some(locations) = result.get("locations").and_then(Value::as_array) {
        let mut out = Vec::new();
        for loc in locations {
            let Some(location_raw) = loc
                .get("location")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let location_kind = loc
                .get("locationKind")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Column");
            let Some(classifications) = loc.get("classifications").and_then(Value::as_array) else {
                continue;
            };
            for cls in classifications {
                let Some(data_type_id_raw) = cls
                    .get("dataTypeId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let (data_category, data_type_name) =
                    if let Some(info) = built_in_data_type(data_type_id_raw) {
                        (info.category, info.name)
                    } else {
                        let cat = cls
                            .get("category")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("Custom");
                        let name = cls
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(data_type_id_raw);
                        (cat, name)
                    };
                out.push(ExtractedDataSecurityFinding {
                    location: clip_chars(location_raw, 250),
                    location_kind: clip_chars(location_kind, 50),
                    data_type_id: clip_chars(&data_type_id_raw.to_ascii_lowercase(), 100),
                    data_category: clip_chars(data_category, 100),
                    data_type_name: clip_chars(data_type_name, 100),
                    finding_key: clip_chars(&format!("{location_raw}:{data_type_id_raw}"), 250),
                });
            }
        }
        return out;
    }

    let Some(legacy_findings) = result.get("findings").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for finding in legacy_findings {
        let schema_name = finding
            .get("schemaName")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let table_name = finding
            .get("tableName")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let column_name = finding
            .get("columnName")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let category = finding
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("Unknown");
        let data_type_id = finding
            .get("dataTypeId")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(category);
        let location = if schema_name.is_empty() {
            format!("{table_name}.{column_name}")
        } else {
            format!("{schema_name}.{table_name}.{column_name}")
        };
        out.push(ExtractedDataSecurityFinding {
            location: clip_chars(&location, 250),
            location_kind: "Column".to_string(),
            data_type_id: clip_chars(&data_type_id.to_ascii_lowercase(), 100),
            data_category: clip_chars(category, 100),
            data_type_name: clip_chars(category, 100),
            finding_key: clip_chars(&format!("{location}:{category}"), 250),
        });
    }
    out
}

pub(super) fn parse_uuid_field(obj: &Value, field: &str) -> Option<Uuid> {
    obj.get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .and_then(|s| Uuid::parse_str(s).ok())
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

/// Persists `apiTokenExpiresAt` reported by a probe collection or connection test
/// and clears `apiTokenExpiryWarnedAt` whenever the token was renewed (new expiry >
/// stored expiry), matching `ou_domain_core::infra_jobs::xcp_ng_token_expiry::record_xcp_ng_token_expiry_from_probe`
/// (`#14467` Finding 7).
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
