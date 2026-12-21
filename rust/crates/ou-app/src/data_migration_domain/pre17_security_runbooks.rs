//! Domain-engine-backed Wave 5 pre-`17.0.0` security & runbook data migrations:
//!
//! - `MoveGoogleSecOpsConnectionsToSecurityEventConnections`
//! - `MoveHuntressConnectionsToWorkflows`
//! - `MoveRunbookSecretsAndCredentialsToVariables`
//! - `RemoveRunbookCredentials`

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_billing::SubscriptionPlans;
use ou_crypto::{decrypt_with_rotation, encrypt, legacy_hash_bare, ENCRYPTED_VALUE_PREFIX};
use ou_db_pg::Slug;
use ou_model_hooks::runner::is_kubernetes_agent_runner_row;
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

pub(super) async fn run_pre17_security_runbooks_migration(
    name: &str,
    deps: &ExecutorDeps,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Option<Result<(), String>> {
    match name {
        "MoveGoogleSecOpsConnectionsToSecurityEventConnections" => Some(
            move_google_secops_connections_to_security_event_connections(
                &deps.pool,
                encryption_secret,
                previous_encryption_secret,
            )
            .await,
        ),
        "MoveHuntressConnectionsToWorkflows" => Some(
            move_huntress_connections_to_workflows(
                deps,
                encryption_secret,
                previous_encryption_secret,
            )
            .await,
        ),
        "MoveRunbookSecretsAndCredentialsToVariables" => Some(
            move_runbook_secrets_and_credentials_to_variables(
                &deps.pool,
                encryption_secret,
                previous_encryption_secret,
                true,
            )
            .await,
        ),
        "RemoveRunbookCredentials" => Some(
            remove_runbook_credentials(&deps.pool, encryption_secret, previous_encryption_secret)
                .await,
        ),
        _ => None,
    }
}

// ============================================================================
// Pure RFC 4648 Standard Base64 helpers (no extra crate dependency needed)
// ============================================================================

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(crate) fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
        out.push(B64_ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHABET[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHABET[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

pub(crate) fn base64_decode_standard(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for (idx, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let is_last = (idx + 1) * 4 == bytes.len();
        let a = b64_val(chunk[0])?;
        let b = b64_val(chunk[1])?;
        let c_pad = chunk[2] == b'=';
        let d_pad = chunk[3] == b'=';
        if (c_pad || d_pad) && !is_last {
            return None;
        }
        if c_pad && !d_pad {
            return None;
        }
        out.push((a << 2) | (b >> 4));
        if !c_pad {
            let c = b64_val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if !d_pad {
                let d = b64_val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

fn unwrap_hashed_string_envelope(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) {
            if obj.get("_type").and_then(Value::as_str) == Some("HashedString") {
                if let Some(val) = obj.get("value").and_then(Value::as_str) {
                    return val.to_string();
                }
            }
        }
    }
    raw.to_string()
}

fn decrypt_maybe_encrypted(
    raw: &str,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Option<String> {
    let unwrapped = unwrap_hashed_string_envelope(raw);
    let trimmed = unwrapped.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) {
        decrypt_with_rotation(trimmed, encryption_secret, previous_encryption_secret)
            .ok()
            .filter(|s| !s.trim().is_empty())
    } else {
        Some(unwrapped)
    }
}

fn is_transient_sqlx_error(err: &sqlx::Error) -> bool {
    if let Some(db) = err.as_database_error() {
        if let Some(code) = db.code() {
            let c = code.as_ref();
            if matches!(
                c,
                "40001" | "40P01" | "57014" | "57P01" | "57P02" | "57P03" | "53300" | "53400"
            ) || c.starts_with("08")
            {
                return true;
            }
        }
    }
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("connection terminated")
        || msg.contains("timeout exceeded when trying to connect")
        || msg.contains("econnreset")
        || msg.contains("etimedout")
        || msg.contains("econnrefused")
        || matches!(err, sqlx::Error::PoolTimedOut | sqlx::Error::Io(_))
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .and_then(|db| db.code())
        .is_some_and(|code| code.as_ref() == "23505")
}

// ============================================================================
// 1. MoveGoogleSecOpsConnectionsToSecurityEventConnections (#111)
// ============================================================================

const GOOGLE_SECOPS_PROVIDER: &str = "google-secops";
const LEGACY_GOOGLE_SECOPS_ATTR_KEY: &str = "oneuptime.google_secops.connection_id";
const GOOGLE_SECOPS_PROVIDER_DETAIL_KEYS: &[&str] = &[
    "includeNonAlertingDetections",
    "basis",
    "sourceCounts",
    "creationLag",
];
const INTERRUPTED_RUN_ERROR: &str = "This operation was still in progress when Google SecOps moved to Security Event Connections, so its outcome was not recorded here. Check the imported security events before running it again.";

fn to_check_key(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_end_matches('-').to_string()
}

pub(crate) fn transform_legacy_google_secops_run_result(raw: Option<Value>) -> Option<Value> {
    let value = raw?;
    let Some(obj) = value.as_object() else {
        return Some(value);
    };

    // Already a SecurityConnectorTestReport?
    let already_new = obj.get("provider").and_then(Value::as_str).is_some()
        && obj.get("summary").and_then(Value::as_str).is_some()
        && obj
            .get("checks")
            .and_then(Value::as_array)
            .is_some_and(|checks| {
                checks.iter().all(|c| {
                    c.as_object()
                        .and_then(|o| o.get("key"))
                        .and_then(Value::as_str)
                        .is_some()
                })
            });
    if already_new {
        return Some(value);
    }

    let mut out = Map::new();
    let mut provider_details = obj
        .get("providerDetails")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    for (k, v) in obj {
        if GOOGLE_SECOPS_PROVIDER_DETAIL_KEYS.contains(&k.as_str()) {
            provider_details.insert(k.clone(), v.clone());
        } else if k != "providerDetails" {
            out.insert(k.clone(), v.clone());
        }
    }
    if !provider_details.is_empty() {
        out.insert(
            "providerDetails".to_string(),
            Value::Object(provider_details),
        );
    }

    if let Some(checks) = obj.get("checks").and_then(Value::as_array) {
        let transformed_checks: Vec<Value> = checks
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let Some(c) = item.as_object() else {
                    return item.clone();
                };
                let name = c
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let key = c
                    .get("key")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| {
                        let k = to_check_key(&name);
                        (!k.is_empty()).then_some(k)
                    })
                    .unwrap_or_else(|| format!("check-{}", i + 1));
                let status = match c.get("status").and_then(Value::as_str) {
                    Some("success") | Some("pass") => "pass",
                    Some("failed") | Some("fail") => "fail",
                    Some("warn") => "warn",
                    _ => "skip",
                };
                let duration_ms = c
                    .get("durationMs")
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite())
                    .unwrap_or(0.0);
                let message = c
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                json!({
                    "key": key,
                    "name": name,
                    "status": status,
                    "durationMs": duration_ms,
                    "message": message,
                })
            })
            .collect();
        out.insert("checks".to_string(), Value::Array(transformed_checks));
    }

    if let Some(samples) = obj.get("samples").and_then(Value::as_array) {
        let transformed_samples: Vec<Value> = samples
            .iter()
            .map(|item| {
                let Some(s) = item.as_object() else {
                    return item.clone();
                };
                let mut m = Map::new();
                if let Some(id) = s.get("id") {
                    m.insert("id".to_string(), id.clone());
                }
                let title = s
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty())
                    .or_else(|| {
                        s.get("ruleName")
                            .and_then(Value::as_str)
                            .filter(|t| !t.is_empty())
                    })
                    .unwrap_or("Untitled detection");
                m.insert("title".to_string(), Value::String(title.to_string()));
                let severity = s
                    .get("severity")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty())
                    .unwrap_or("Unknown");
                m.insert("severity".to_string(), Value::String(severity.to_string()));
                if let Some(ct) = s.get("createdTime").and_then(Value::as_str) {
                    m.insert("createdTime".to_string(), Value::String(ct.to_string()));
                }
                if let Some(et) = s
                    .get("eventTime")
                    .and_then(Value::as_str)
                    .or_else(|| s.get("detectionTime").and_then(Value::as_str))
                {
                    m.insert("eventTime".to_string(), Value::String(et.to_string()));
                }
                if let Some(is_alert) = s.get("isAlert").and_then(Value::as_bool) {
                    m.insert("isAlert".to_string(), Value::Bool(is_alert));
                }
                Value::Object(m)
            })
            .collect();
        out.insert("samples".to_string(), Value::Array(transformed_samples));
    }

    out.insert(
        "provider".to_string(),
        Value::String(GOOGLE_SECOPS_PROVIDER.to_string()),
    );
    out.insert(
        "eventAttributeKey".to_string(),
        Value::String(LEGACY_GOOGLE_SECOPS_ATTR_KEY.to_string()),
    );

    Some(Value::Object(out))
}

pub(crate) fn transform_legacy_google_secops_last_poll_result(
    raw: Option<Value>,
    cursor: Option<&str>,
) -> Option<Value> {
    let mut transformed = transform_legacy_google_secops_run_result(raw)?;
    if let Some(obj) = transformed.as_object_mut() {
        let is_poll = obj.get("type").and_then(Value::as_str) == Some("poll");
        let has_overlap = obj.get("overlapFloor").and_then(Value::as_str).is_some();
        if is_poll && !has_overlap {
            if let Some(cursor_dt) = cursor.and_then(|c| DateTime::parse_from_rfc3339(c).ok()) {
                let cursor_utc = cursor_dt.with_timezone(&Utc);
                let forced = obj.get("forcedAdvance").and_then(Value::as_bool) == Some(true);
                let window_end_match = obj
                    .get("windowEnd")
                    .and_then(Value::as_str)
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .is_some_and(|dt| dt.with_timezone(&Utc) == cursor_utc);
                let window_start_match = obj
                    .get("windowStart")
                    .and_then(Value::as_str)
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .is_some_and(|dt| dt.with_timezone(&Utc) == cursor_utc);
                if (forced && window_end_match) || window_start_match {
                    obj.insert(
                        "overlapFloor".to_string(),
                        Value::String(cursor_utc.to_rfc3339_opts(SecondsFormat::Millis, true)),
                    );
                }
            }
        }
    }
    Some(transformed)
}

async fn move_google_secops_connections_to_security_event_connections(
    pool: &PgPool,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Result<(), String> {
    let (has_conn_table, has_run_table): (bool, bool) = sqlx::query_as(
        r#"SELECT to_regclass('"GoogleSecOpsConnection"') IS NOT NULL,
                  to_regclass('"GoogleSecOpsConnectionRun"') IS NOT NULL"#,
    )
    .fetch_one(pool)
    .await
    .map_err(|err| err.to_string())?;

    if !has_conn_table {
        return Ok(());
    }

    let rows = sqlx::query(
        r#"SELECT "_id", "createdAt", "updatedAt", "projectId", "name", "region",
                  "instanceResourceName", "serviceAccountJson", "isEnabled",
                  "pollIntervalInMinutes", "includeNonAlertingDetections",
                  "lastSuccessfulPollAt", "lastEventIngestedAt", "lastPollResult",
                  "lastPolledAt", "cursor", "lastError", "createdByUserId"
           FROM "GoogleSecOpsConnection"
           WHERE "deletedAt" IS NULL
           ORDER BY "_id""#,
    )
    .fetch_all(pool)
    .await
    .map_err(|err| err.to_string())?;

    let migrated_at = Utc::now();
    let mut not_moved_transiently: Vec<Uuid> = Vec::new();
    let mut run_history_transient_failures: Vec<Uuid> = Vec::new();
    let mut copied_count: usize = 0;

    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        let project_id: Uuid = row.try_get("projectId").map_err(|err| err.to_string())?;

        let exists: Option<Uuid> = match sqlx::query_scalar(
            r#"SELECT "_id" FROM "SecurityEventConnection"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        {
            Ok(v) => v,
            Err(err) => {
                if is_transient_sqlx_error(&err) {
                    not_moved_transiently.push(id);
                } else {
                    tracing::error!(%id, error = %err, "MoveGoogleSecOpsConnections: existence check failed");
                }
                continue;
            }
        };

        if exists.is_none() {
            let raw_sa: Option<String> = row.try_get("serviceAccountJson").ok().flatten();
            let Some(decrypted_sa) = raw_sa.as_deref().and_then(|raw| {
                decrypt_maybe_encrypted(raw, encryption_secret, previous_encryption_secret)
            }) else {
                tracing::error!(
                    %id,
                    "MoveGoogleSecOpsConnections: could not decrypt serviceAccountJson; skipping connection"
                );
                continue;
            };
            let secrets_json = match serde_json::to_string(&json!({
                "serviceAccountJson": decrypted_sa
            })) {
                Ok(s) => s,
                Err(_) => continue,
            };
            let secrets_ct = encrypt(&secrets_json, encryption_secret);

            let name: String = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .unwrap_or_default();
            let region: String = row
                .try_get::<Option<String>, _>("region")
                .ok()
                .flatten()
                .unwrap_or_default();
            let instance_resource_name: String = row
                .try_get::<Option<String>, _>("instanceResourceName")
                .ok()
                .flatten()
                .unwrap_or_default();
            let config = json!({
                "region": region,
                "instanceResourceName": instance_resource_name,
            });
            let is_enabled =
                row.try_get::<Option<bool>, _>("isEnabled").ok().flatten() != Some(false);
            let poll_interval: i32 = row
                .try_get::<Option<i32>, _>("pollIntervalInMinutes")
                .ok()
                .flatten()
                .unwrap_or(5);
            let alerting_only = row
                .try_get::<Option<bool>, _>("includeNonAlertingDetections")
                .ok()
                .flatten()
                != Some(true);
            let cursor: Option<String> = row.try_get("cursor").ok().flatten();
            let last_poll_result_raw: Option<Value> = row.try_get("lastPollResult").ok().flatten();
            let last_poll_result = transform_legacy_google_secops_last_poll_result(
                last_poll_result_raw,
                cursor.as_deref(),
            );
            let last_polled_at: Option<DateTime<Utc>> = row.try_get("lastPolledAt").ok().flatten();
            let last_successful_poll_at: Option<DateTime<Utc>> =
                row.try_get("lastSuccessfulPollAt").ok().flatten();
            let last_event_ingested_at: Option<DateTime<Utc>> =
                row.try_get("lastEventIngestedAt").ok().flatten();
            let last_error: Option<String> = row.try_get("lastError").ok().flatten();
            let created_by_user_id: Option<Uuid> = row.try_get("createdByUserId").ok().flatten();
            let created_at: DateTime<Utc> = row
                .try_get::<Option<DateTime<Utc>>, _>("createdAt")
                .ok()
                .flatten()
                .unwrap_or(migrated_at);
            let updated_at: DateTime<Utc> = row
                .try_get::<Option<DateTime<Utc>>, _>("updatedAt")
                .ok()
                .flatten()
                .unwrap_or(created_at);

            let insert_res = sqlx::query(
                r#"INSERT INTO "SecurityEventConnection" (
                       "_id", "createdAt", "updatedAt", "version", "projectId",
                       "provider", "name", "config", "secrets", "isEnabled",
                       "pollIntervalInMinutes", "alertingOnly", "cursor",
                       "lastPolledAt", "lastSuccessfulPollAt", "lastEventIngestedAt",
                       "lastPollResult", "lastError", "createdByUserId",
                       "createdByActorType"
                   ) VALUES (
                       $1, $2, $3, 1, $4,
                       $5, $6, $7::jsonb, $8, $9,
                       $10, $11, $12,
                       $13, $14, $15,
                       $16::jsonb, $17, $18,
                       'System'
                   )"#,
            )
            .bind(id)
            .bind(created_at)
            .bind(updated_at)
            .bind(project_id)
            .bind(GOOGLE_SECOPS_PROVIDER)
            .bind(&name)
            .bind(&config)
            .bind(&secrets_ct)
            .bind(is_enabled)
            .bind(poll_interval)
            .bind(alerting_only)
            .bind(&cursor)
            .bind(last_polled_at)
            .bind(last_successful_poll_at)
            .bind(last_event_ingested_at)
            .bind(&last_poll_result)
            .bind(&last_error)
            .bind(created_by_user_id)
            .execute(pool)
            .await;

            match insert_res {
                Ok(_) => copied_count += 1,
                Err(err) if is_unique_violation(&err) => {}
                Err(err) => {
                    if is_transient_sqlx_error(&err) {
                        not_moved_transiently.push(id);
                    } else {
                        tracing::error!(%id, error = %err, "MoveGoogleSecOpsConnections: insert failed");
                    }
                    continue;
                }
            }
        }

        // Disable legacy row.
        if let Err(err) = sqlx::query(
            r#"UPDATE "GoogleSecOpsConnection" SET "isEnabled" = false WHERE "_id" = $1"#,
        )
        .bind(id)
        .execute(pool)
        .await
        {
            if is_transient_sqlx_error(&err) {
                not_moved_transiently.push(id);
            } else {
                tracing::error!(%id, error = %err, "MoveGoogleSecOpsConnections: failed disabling legacy row");
            }
        }

        // Copy up to 500 most recent runs.
        if has_run_table {
            let runs = match sqlx::query(
                r#"SELECT "_id", "createdAt", "updatedAt", "requestedByUserId",
                          "type", "status", "startedAt", "completedAt",
                          "request", "result", "error"
                   FROM "GoogleSecOpsConnectionRun"
                   WHERE "googleSecOpsConnectionId" = $1 AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC, "_id" DESC
                   LIMIT 500"#,
            )
            .bind(id)
            .fetch_all(pool)
            .await
            {
                Ok(r) => r,
                Err(err) => {
                    if is_transient_sqlx_error(&err) {
                        run_history_transient_failures.push(id);
                    } else {
                        tracing::error!(%id, error = %err, "MoveGoogleSecOpsConnections: failed loading runs");
                    }
                    continue;
                }
            };

            for run in runs {
                let Ok(run_id) = run.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                let run_created: DateTime<Utc> = run
                    .try_get::<Option<DateTime<Utc>>, _>("createdAt")
                    .ok()
                    .flatten()
                    .unwrap_or(migrated_at);
                let run_updated: DateTime<Utc> = run
                    .try_get::<Option<DateTime<Utc>>, _>("updatedAt")
                    .ok()
                    .flatten()
                    .unwrap_or(run_created);
                let requested_by: Option<Uuid> = run.try_get("requestedByUserId").ok().flatten();
                let run_type: String = run
                    .try_get::<Option<String>, _>("type")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "poll".to_string());
                let raw_status: String = run
                    .try_get::<Option<String>, _>("status")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let is_active = matches!(raw_status.as_str(), "queued" | "running");
                let status = if is_active {
                    "failed".to_string()
                } else {
                    raw_status
                };
                let started_at: Option<DateTime<Utc>> = run.try_get("startedAt").ok().flatten();
                let completed_at: Option<DateTime<Utc>> = if is_active {
                    Some(migrated_at)
                } else {
                    run.try_get("completedAt").ok().flatten()
                };
                let request: Option<Value> = run.try_get("request").ok().flatten();
                let result =
                    transform_legacy_google_secops_run_result(run.try_get("result").ok().flatten());
                let error_msg: Option<String> = if is_active {
                    Some(INTERRUPTED_RUN_ERROR.to_string())
                } else {
                    run.try_get("error").ok().flatten()
                };

                if let Err(err) = sqlx::query(
                    r#"INSERT INTO "SecurityEventConnectionRun" (
                           "_id", "createdAt", "updatedAt", "version", "projectId",
                           "securityEventConnectionId", "requestedByUserId",
                           "type", "status", "startedAt", "completedAt",
                           "request", "result", "error", "createdByActorType"
                       ) VALUES (
                           $1, $2, $3, 1, $4,
                           $5, $6,
                           $7, $8, $9, $10,
                           $11::jsonb, $12::jsonb, $13, 'System'
                       ) ON CONFLICT ("_id") DO NOTHING"#,
                )
                .bind(run_id)
                .bind(run_created)
                .bind(run_updated)
                .bind(project_id)
                .bind(id)
                .bind(requested_by)
                .bind(&run_type)
                .bind(&status)
                .bind(started_at)
                .bind(completed_at)
                .bind(&request)
                .bind(&result)
                .bind(&error_msg)
                .execute(pool)
                .await
                {
                    if is_transient_sqlx_error(&err) {
                        run_history_transient_failures.push(id);
                        break;
                    }
                    tracing::error!(%id, %run_id, error = %err, "MoveGoogleSecOpsConnections: failed copying run");
                }
            }
        }
    }

    if !not_moved_transiently.is_empty() || !run_history_transient_failures.is_empty() {
        return Err(format!(
            "MoveGoogleSecOpsConnectionsToSecurityEventConnections had transient failures (connections={not_moved_transiently:?}, run_history={run_history_transient_failures:?})"
        ));
    }

    tracing::info!(
        "MoveGoogleSecOpsConnectionsToSecurityEventConnections: copied {copied_count} connection(s)."
    );
    Ok(())
}

// ============================================================================
// 2. MoveHuntressConnectionsToWorkflows (#141)
// ============================================================================

const HUNTRESS_DELIVERY_CACHE_NAMESPACE: &str = "huntress-workflow-delivery";
const HUNTRESS_DELIVERY_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const MOVED_WORKFLOW_DESCRIPTION: &str =
    "Moved from Huntress connections when Huntress reports started opening incidents through Workflows.";

fn is_valid_whsec_signing_secret(secret: &str) -> bool {
    let Some(encoded) = secret.strip_prefix("whsec_") else {
        return false;
    };
    base64_decode_standard(encoded).is_some_and(|raw| (16..=512).contains(&raw.len()))
}

pub(crate) struct HuntressWorkflowGraphInput<'a> {
    pub(crate) watched_organizations: Option<&'a str>,
    pub(crate) critical_severity_id: Option<Uuid>,
    pub(crate) high_severity_id: Option<Uuid>,
    pub(crate) low_severity_id: Option<Uuid>,
    pub(crate) resolve_when_closes: Option<bool>,
    pub(crate) label_ids: &'a [Uuid],
    pub(crate) on_call_policy_ids: &'a [Uuid],
    pub(crate) page_on_call_for: Option<&'a str>,
}

pub(crate) fn build_huntress_incident_workflow_graph(
    input: &HuntressWorkflowGraphInput<'_>,
) -> Value {
    let HuntressWorkflowGraphInput {
        watched_organizations,
        critical_severity_id,
        high_severity_id,
        low_severity_id,
        resolve_when_closes,
        label_ids,
        on_call_policy_ids,
        page_on_call_for,
    } = *input;
    let mut trigger_args = Map::new();
    if let Some(orgs) = watched_organizations {
        let lines: Vec<&str> = orgs
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if !lines.is_empty() {
            trigger_args.insert("organizations".to_string(), Value::String(lines.join("\n")));
        }
    }
    if let Some(id) = critical_severity_id {
        trigger_args.insert(
            "critical-incident-severity".to_string(),
            Value::String(id.to_string()),
        );
    }
    if let Some(id) = high_severity_id {
        trigger_args.insert(
            "high-incident-severity".to_string(),
            Value::String(id.to_string()),
        );
    }
    if let Some(id) = low_severity_id {
        trigger_args.insert(
            "low-incident-severity".to_string(),
            Value::String(id.to_string()),
        );
    }

    let mut label_tokens =
        vec!["{{local.components.huntress-1.returnValues.organization-label-id}}".to_string()];
    for id in label_ids {
        label_tokens.push(id.to_string());
    }

    let mut incident_args = Map::new();
    incident_args.insert(
        "what-happened".to_string(),
        json!("{{local.components.huntress-1.returnValues.event}}"),
    );
    incident_args.insert(
        "outside-id".to_string(),
        json!("{{local.components.huntress-1.returnValues.report-id}}"),
    );
    incident_args.insert("outside-id-field".to_string(), json!("huntressReportId"));
    incident_args.insert(
        "title".to_string(),
        json!("{{local.components.huntress-1.returnValues.incident-title}}"),
    );
    incident_args.insert(
        "description".to_string(),
        json!("{{local.components.huntress-1.returnValues.incident-description}}"),
    );
    incident_args.insert(
        "severity".to_string(),
        json!("{{local.components.huntress-1.returnValues.incident-severity-id}}"),
    );
    incident_args.insert(
        "note".to_string(),
        json!("{{local.components.huntress-1.returnValues.note}}"),
    );
    incident_args.insert("labels".to_string(), json!(label_tokens.join(", ")));
    if resolve_when_closes == Some(false) {
        incident_args.insert("note-instead-of-resolving".to_string(), Value::Bool(true));
    }

    struct StepDef {
        component_id: &'static str,
        metadata_id: &'static str,
        component_type: &'static str,
        from_port: Option<&'static str>,
        args: Map<String, Value>,
    }

    let mut defs = vec![
        StepDef {
            component_id: "huntress-1",
            metadata_id: "huntress-incident-report",
            component_type: "Trigger",
            from_port: None,
            args: trigger_args,
        },
        StepDef {
            component_id: "incident-from-another-tool-1",
            metadata_id: "incident-from-another-tool",
            component_type: "Component",
            from_port: Some("out"),
            args: incident_args,
        },
    ];

    if !on_call_policy_ids.is_empty() {
        let level = match page_on_call_for {
            Some("critical") => "critical",
            Some("low") => "low",
            _ => "high",
        };
        let has_cond = level != "low";
        if has_cond {
            let mut cond_args = Map::new();
            cond_args.insert("input-1-type".to_string(), json!("text"));
            cond_args.insert(
                "input-1".to_string(),
                json!("{{local.components.huntress-1.returnValues.severity}}"),
            );
            cond_args.insert(
                "operator".to_string(),
                json!(if level == "critical" { "==" } else { "!=" }),
            );
            cond_args.insert("input-2-type".to_string(), json!("text"));
            cond_args.insert(
                "input-2".to_string(),
                json!(if level == "critical" {
                    "critical"
                } else {
                    "low"
                }),
            );
            defs.push(StepDef {
                component_id: "if-page-1",
                metadata_id: "if-else",
                component_type: "Component",
                from_port: Some("opened"),
                args: cond_args,
            });
        }

        let mut page_args = Map::new();
        page_args.insert(
            "on-call-policies".to_string(),
            Value::Array(
                on_call_policy_ids
                    .iter()
                    .map(|id| Value::String(id.to_string()))
                    .collect(),
            ),
        );
        page_args.insert("about".to_string(), json!("incident"));
        page_args.insert(
            "incident-id".to_string(),
            json!("{{local.components.incident-from-another-tool-1.returnValues.record._id}}"),
        );
        defs.push(StepDef {
            component_id: "page-on-call-policy-1",
            metadata_id: "page-on-call-policy",
            component_type: "Component",
            from_port: Some(if has_cond { "yes" } else { "opened" }),
            args: page_args,
        });
    }

    let mut nodes = Vec::with_capacity(defs.len());
    let mut edges = Vec::with_capacity(defs.len().saturating_sub(1));
    let mut prev_node_id: Option<String> = None;

    for (idx, def) in defs.into_iter().enumerate() {
        let node_id = Uuid::new_v4().to_string();
        let internal_id = Uuid::new_v4().to_string();
        let y = 100 + (idx as i64) * 220;
        nodes.push(json!({
            "id": node_id,
            "type": "node",
            "position": { "x": 100, "y": y },
            "data": {
                "id": def.component_id,
                "nodeType": "Node",
                "componentType": def.component_type,
                "metadataId": def.metadata_id,
                "internalId": internal_id,
                "error": "",
                "arguments": Value::Object(def.args),
                "returnValues": {}
            }
        }));
        if let (Some(source), Some(from_port)) = (prev_node_id, def.from_port) {
            edges.push(json!({
                "id": Uuid::new_v4().to_string(),
                "source": source,
                "target": node_id,
                "sourceHandle": from_port,
                "targetHandle": "in"
            }));
        }
        prev_node_id = Some(node_id);
    }

    json!({
        "nodes": nodes,
        "edges": edges
    })
}

async fn move_huntress_connections_to_workflows(
    deps: &ExecutorDeps,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Result<(), String> {
    let (has_conn_table, has_report_table): (bool, bool) = sqlx::query_as(
        r#"SELECT to_regclass('"HuntressConnection"') IS NOT NULL,
                  to_regclass('"HuntressIncidentReport"') IS NOT NULL"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    if !has_conn_table {
        return Ok(());
    }

    let connections = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "signingSecret", "pageOnCallFor",
                  "criticalIncidentSeverityId", "highIncidentSeverityId",
                  "lowIncidentSeverityId", "watchedOrganizations",
                  "resolveIncidentWhenReportCloses", "lastEventReceivedAt",
                  "lastError", "lastErrorAt", "createdByUserId"
           FROM "HuntressConnection"
           WHERE "deletedAt" IS NULL
           ORDER BY "_id""#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    let billing_enabled = crate::billing_enabled(&deps.env);
    let plans = if billing_enabled {
        let env_pairs: Vec<(String, String)> = [
            "SUBSCRIPTION_PLAN_FREE",
            "SUBSCRIPTION_PLAN_GROWTH",
            "SUBSCRIPTION_PLAN_SCALE",
            "SUBSCRIPTION_PLAN_ENTERPRISE",
        ]
        .into_iter()
        .filter_map(|k| Some((k.to_string(), deps.env.get(k)?.to_string())))
        .collect();
        Some(SubscriptionPlans::from_env(env_pairs))
    } else {
        None
    };

    let mut projects_told: HashSet<Uuid> = HashSet::new();
    let mut moved_count: usize = 0;

    for row in connections {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        let project_id: Uuid = row.try_get("projectId").map_err(|err| err.to_string())?;

        let existing: Option<Uuid> = match sqlx::query_scalar(
            r#"SELECT "_id" FROM "Workflow" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&deps.pool)
        .await
        {
            Ok(v) => v,
            Err(err) => {
                tracing::error!(%id, error = %err, "MoveHuntressConnections: failed checking existing workflow");
                continue;
            }
        };

        let mut moved_this = false;
        if existing.is_none() {
            let on_call_policy_ids: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "onCallDutyPolicyId"
                   FROM "HuntressConnectionOnCallDutyPolicy"
                   WHERE "huntressConnectionId" = $1
                   ORDER BY "onCallDutyPolicyId""#,
            )
            .bind(id)
            .fetch_all(&deps.pool)
            .await
            .unwrap_or_default();

            let label_ids: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "labelId"
                   FROM "HuntressConnectionLabel"
                   WHERE "huntressConnectionId" = $1
                   ORDER BY "labelId""#,
            )
            .bind(id)
            .fetch_all(&deps.pool)
            .await
            .unwrap_or_default();

            let taken_names: HashSet<String> = sqlx::query_scalar::<_, Option<String>>(
                r#"SELECT "name" FROM "Workflow" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_all(&deps.pool)
            .await
            .unwrap_or_default()
            .into_iter()
            .flatten()
            .map(|n| n.trim().to_ascii_lowercase())
            .collect();

            let base_name: String = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Huntress".to_string());
            let mut wf_name = base_name.clone();
            let mut suffix = 2usize;
            while taken_names.contains(&wf_name.to_ascii_lowercase()) {
                wf_name = format!("{base_name} ({suffix})");
                suffix += 1;
            }
            let slug = Slug::get_slug(&wf_name, Some(100));

            let watched_orgs: Option<String> = row.try_get("watchedOrganizations").ok().flatten();
            let critical_sev: Option<Uuid> =
                row.try_get("criticalIncidentSeverityId").ok().flatten();
            let high_sev: Option<Uuid> = row.try_get("highIncidentSeverityId").ok().flatten();
            let low_sev: Option<Uuid> = row.try_get("lowIncidentSeverityId").ok().flatten();
            let resolve_when_closes: Option<bool> = row
                .try_get("resolveIncidentWhenReportCloses")
                .ok()
                .flatten();
            let page_on_call_for: Option<String> = row.try_get("pageOnCallFor").ok().flatten();

            let graph = build_huntress_incident_workflow_graph(&HuntressWorkflowGraphInput {
                watched_organizations: watched_orgs.as_deref(),
                critical_severity_id: critical_sev,
                high_severity_id: high_sev,
                low_severity_id: low_sev,
                resolve_when_closes,
                label_ids: &label_ids,
                on_call_policy_ids: &on_call_policy_ids,
                page_on_call_for: page_on_call_for.as_deref(),
            });

            let signing_secret_raw: Option<String> = row.try_get("signingSecret").ok().flatten();
            let valid_signing_secret = signing_secret_raw
                .as_deref()
                .and_then(|s| {
                    decrypt_maybe_encrypted(s, encryption_secret, previous_encryption_secret)
                })
                .filter(|plain| is_valid_whsec_signing_secret(plain));
            let encrypted_signing_secret = valid_signing_secret
                .as_deref()
                .map(|plain| encrypt(plain, encryption_secret));
            let is_signing_secret_set = encrypted_signing_secret.is_some();

            let webhook_secret_plain = id.to_string();
            let webhook_secret_encrypted = encrypt(&webhook_secret_plain, encryption_secret);
            let webhook_secret_hash = legacy_hash_bare(&webhook_secret_plain, encryption_secret);
            let created_by: Option<Uuid> = row.try_get("createdByUserId").ok().flatten();
            let trigger_args = graph["nodes"][0]["data"]["arguments"].clone();

            let insert_res = sqlx::query(
                r#"INSERT INTO "Workflow" (
                       "_id", "version", "projectId", "name", "slug", "description",
                       "isEnabled", "graph", "triggerId", "triggerArguments",
                       "webhookSecretKey", "webhookSecretKeyHash",
                       "webhookSigningSecret", "isWebhookSigningSecretSet",
                       "createdByUserId", "createdByActorType"
                   ) VALUES (
                       $1, 1, $2, $3, $4, $5,
                       true, $6::jsonb, 'huntress-incident-report', $7::jsonb,
                       $8, $9,
                       $10, $11,
                       $12, 'System'
                   )"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(&wf_name)
            .bind(&slug)
            .bind(MOVED_WORKFLOW_DESCRIPTION)
            .bind(&graph)
            .bind(&trigger_args)
            .bind(&webhook_secret_encrypted)
            .bind(&webhook_secret_hash)
            .bind(&encrypted_signing_secret)
            .bind(is_signing_secret_set)
            .bind(created_by)
            .execute(&deps.pool)
            .await;

            match insert_res {
                Ok(_) => {
                    moved_this = true;
                    moved_count += 1;
                }
                Err(err) if is_unique_violation(&err) => {}
                Err(err) => {
                    tracing::error!(%id, error = %err, "MoveHuntressConnections: failed creating Workflow");
                    continue;
                }
            }

            let last_event_at: Option<DateTime<Utc>> =
                row.try_get("lastEventReceivedAt").ok().flatten();
            let last_error: Option<String> = row.try_get("lastError").ok().flatten();
            let last_error_at: Option<DateTime<Utc>> = row.try_get("lastErrorAt").ok().flatten();
            if last_event_at.is_some() || (last_error.is_some() && last_error_at.is_some()) {
                let _ = sqlx::query(
                    r#"UPDATE "Workflow"
                       SET "lastWebhookRequestAt" = COALESCE($2, "lastWebhookRequestAt"),
                           "lastWebhookError" = CASE WHEN $3 IS NOT NULL AND $4 IS NOT NULL THEN $3 ELSE "lastWebhookError" END,
                           "lastWebhookErrorAt" = CASE WHEN $3 IS NOT NULL AND $4 IS NOT NULL THEN $4 ELSE "lastWebhookErrorAt" END
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .bind(last_event_at)
                .bind(&last_error)
                .bind(last_error_at)
                .execute(&deps.pool)
                .await;
            }
        }

        // Backfill Incident.customFields.huntressReportId and Valkey delivery dedup keys.
        if has_report_table {
            let reports = sqlx::query(
                r#"SELECT "huntressIncidentReportId", "incidentId", "appliedMessageIds", "updatedAt"
                   FROM "HuntressIncidentReport"
                   WHERE "huntressConnectionId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .fetch_all(&deps.pool)
            .await
            .unwrap_or_default();

            let cutoff_7d = Utc::now() - ChronoDuration::days(7);
            for rep in reports {
                let report_id: Option<String> =
                    rep.try_get("huntressIncidentReportId").ok().flatten();
                let incident_id: Option<Uuid> = rep.try_get("incidentId").ok().flatten();
                if let (Some(report_id), Some(incident_id)) =
                    (report_id.as_deref().filter(|s| !s.is_empty()), incident_id)
                {
                    let _ = sqlx::query(
                        r#"UPDATE "Incident"
                           SET "customFields" = COALESCE("customFields", '{}'::jsonb)
                               || jsonb_build_object('huntressReportId', $1::text)
                           WHERE "_id" = $2
                             AND "projectId" = $3
                             AND NOT (COALESCE("customFields", '{}'::jsonb) ? 'huntressReportId')"#,
                    )
                    .bind(report_id)
                    .bind(incident_id)
                    .bind(project_id)
                    .execute(&deps.pool)
                    .await;
                }

                let updated_at: Option<DateTime<Utc>> = rep.try_get("updatedAt").ok().flatten();
                if let Some(updated_at) = updated_at.filter(|ts| *ts >= cutoff_7d) {
                    let applied: Option<Value> = rep.try_get("appliedMessageIds").ok().flatten();
                    if let Some(arr) = applied.and_then(|v| v.as_array().cloned()) {
                        let ts_str = updated_at.to_rfc3339_opts(SecondsFormat::Millis, true);
                        for item in arr {
                            if let Some(msg_id) =
                                item.as_str().map(str::trim).filter(|s| !s.is_empty())
                            {
                                let key =
                                    format!("{HUNTRESS_DELIVERY_CACHE_NAMESPACE}-{id}:{msg_id}");
                                if deps.cache.get(&key).await.ok().flatten().is_none() {
                                    let _ = deps
                                        .cache
                                        .set(&key, ts_str.clone(), HUNTRESS_DELIVERY_TTL)
                                        .await;
                                }
                            }
                        }
                    }
                }
            }
        }

        // Optional cloud plan notice for Free plan projects (0 workflow runs).
        if moved_this && billing_enabled && !projects_told.contains(&project_id) {
            if let Some(plans) = &plans {
                if let Ok(Some(proj_row)) = sqlx::query(
                    r#"SELECT "name", "paymentProviderPlanId"
                       FROM "Project"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .fetch_optional(&deps.pool)
                .await
                {
                    let plan_id: Option<String> =
                        proj_row.try_get("paymentProviderPlanId").ok().flatten();
                    let is_free = plan_id
                        .as_deref()
                        .and_then(|pid| plans.plan_type(pid).ok())
                        .is_some_and(|plan_name| plan_name == "Free");
                    if is_free {
                        projects_told.insert(project_id);
                        let project_name: String = proj_row
                            .try_get::<Option<String>, _>("name")
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| "your project".to_string());
                        let owner_emails: Vec<String> = sqlx::query_scalar(
                            r#"SELECT DISTINCT u."email"
                               FROM "TeamPermission" tp
                               JOIN "TeamMember" tm ON tm."teamId" = tp."teamId"
                                 AND tm."projectId" = tp."projectId"
                                 AND tm."hasAcceptedInvitation" = true
                                 AND tm."deletedAt" IS NULL
                               JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
                               WHERE tp."projectId" = $1
                                 AND tp."permission" = 'ProjectOwner'
                                 AND COALESCE(tp."isBlockPermission", false) = false
                                 AND tp."deletedAt" IS NULL
                                 AND u."email" IS NOT NULL AND u."email" <> ''"#,
                        )
                        .bind(project_id)
                        .fetch_all(&deps.pool)
                        .await
                        .unwrap_or_default();
                        let mail = deps.effective_mail_service();
                        let subject =
                            format!("Huntress reports stopped opening incidents in {project_name}");
                        let message = format!(
                            "Huntress connections moved to Workflows in {project_name}. The Free plan includes 0 workflow runs; upgrade in Project Settings &gt; Billing to resume opening incidents from Huntress reports."
                        );
                        for email in owner_emails {
                            let mut vars = Map::new();
                            vars.insert("subject".to_string(), Value::String(subject.clone()));
                            vars.insert("message".to_string(), Value::String(message.clone()));
                            let outgoing = OutgoingEmail {
                                to_email: email,
                                envelope: EmailEnvelope {
                                    subject: subject.clone(),
                                    is_subject_literal: true,
                                    template_type: Some("SimpleMessage.hbs".to_string()),
                                    vars,
                                    body: Some(String::new()),
                                    language: None,
                                },
                                ..OutgoingEmail::default()
                            };
                            let _ = mail
                                .send(
                                    &outgoing,
                                    &EmailSendOptions {
                                        timeout: Some(Duration::from_secs(60)),
                                        ..EmailSendOptions::default()
                                    },
                                )
                                .await;
                        }
                    }
                }
            }
        }
    }

    tracing::info!(
        "MoveHuntressConnectionsToWorkflows: moved {moved_count} Huntress connection(s) to Workflows."
    );
    Ok(())
}

// ============================================================================
// 3 & 4. MoveRunbookSecretsAndCredentialsToVariables (#173) &
//        RemoveRunbookCredentials (#174)
// ============================================================================

const RUNBOOK_VAR_MAX_LEN: usize = 100;

struct VariableNameAllocator {
    existing: HashSet<String>,
    allocated: HashSet<String>,
}

impl VariableNameAllocator {
    fn new(existing_names: impl IntoIterator<Item = String>) -> Self {
        let mut existing = HashSet::new();
        let mut allocated = HashSet::new();
        for name in existing_names {
            let low = name.to_ascii_lowercase();
            existing.insert(low.clone());
            allocated.insert(low);
        }
        Self {
            existing,
            allocated,
        }
    }

    fn existed_before(&self, name: &str) -> bool {
        self.existing.contains(&name.to_ascii_lowercase())
    }

    fn take(&mut self, name: &str) {
        self.allocated.insert(name.to_ascii_lowercase());
    }

    fn allocate(&mut self, base: &str) -> String {
        let candidate = truncate_chars(base, RUNBOOK_VAR_MAX_LEN);
        if self.allocated.insert(candidate.to_ascii_lowercase()) {
            return candidate;
        }
        let mut suffix = 2usize;
        loop {
            let tail = format!("-{suffix}");
            let head = truncate_chars(base, RUNBOOK_VAR_MAX_LEN.saturating_sub(tail.len()));
            let next = format!("{head}{tail}");
            if self.allocated.insert(next.to_ascii_lowercase()) {
                return next;
            }
            suffix += 1;
        }
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

pub(crate) fn to_runbook_variable_name(
    raw: Option<&str>,
    fallback: &str,
    max_len: usize,
) -> String {
    let cleaned: String = raw
        .unwrap_or("")
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(max_len)
        .collect();
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '_') {
        truncate_chars(fallback, max_len)
    } else {
        cleaned
    }
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub(crate) fn build_service_account_kubeconfig(
    name: &str,
    api_server_url: &str,
    token: &str,
    ca_certificate: Option<&str>,
) -> String {
    let q_name = serde_json::to_string(name).unwrap_or_else(|_| "\"cluster\"".to_string());
    let q_server = serde_json::to_string(api_server_url).unwrap_or_else(|_| "\"\"".to_string());
    let q_token = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_string());
    let ca_line = ca_certificate
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|ca| {
            let encoded = base64_encode(ca.as_bytes());
            format!("\n      certificate-authority-data: {encoded}")
        })
        .unwrap_or_default();
    format!(
        "apiVersion: v1\nkind: Config\nclusters:\n  - name: {q_name}\n    cluster:\n      server: {q_server}{ca_line}\ncontexts:\n  - name: {q_name}\n    context:\n      cluster: {q_name}\n      user: {q_name}\ncurrent-context: {q_name}\nusers:\n  - name: {q_name}\n    user:\n      token: {q_token}\n"
    )
}

pub(crate) fn kubectl_script_for_legacy_k8s_step(config: &Map<String, Value>) -> String {
    let kind_raw = config
        .get("workloadKind")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let resource = match kind_raw {
        "Deployment" => Some("deployment"),
        "StatefulSet" => Some("statefulset"),
        "DaemonSet" => Some("daemonset"),
        _ => None,
    };
    let namespace = config
        .get("namespace")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let workload_name = config
        .get("workloadName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let fail = |msg: &str| format!("# {msg}\necho {} >&2\nexit 1\n", shell_single_quote(msg));

    let Some(resource) = resource else {
        return fail("Unsupported legacy Kubernetes workload kind.");
    };
    let (Some(ns), Some(name)) = (namespace, workload_name) else {
        return fail("Legacy Kubernetes step was missing namespace or workload name.");
    };

    let action = config
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("RestartWorkload");
    match action {
        "ScaleWorkload" => {
            if kind_raw == "DaemonSet" {
                return fail("DaemonSet workloads cannot be scaled.");
            }
            let replicas = config.get("replicas").and_then(Value::as_i64);
            let Some(replicas) = replicas.filter(|&r| r >= 0) else {
                return fail("Legacy Kubernetes scale step had an invalid replica count.");
            };
            format!(
                "# Scale {resource}/{name} in namespace {ns} to {replicas} replica(s).\nkubectl patch {resource} {} --namespace {} --subresource scale --patch '{{\"spec\":{{\"replicas\":{replicas}}}}}'\n",
                shell_single_quote(name),
                shell_single_quote(ns),
            )
        }
        "RestartWorkload" => {
            format!(
                "# Restart {resource}/{name} in namespace {ns}: a new pod template annotation makes the controller replace its pods, as kubectl rollout restart does.\npatch=$(printf '{{\"spec\":{{\"template\":{{\"metadata\":{{\"annotations\":{{\"kubectl.kubernetes.io/restartedAt\":\"%s\"}}}}}}}}}}' \"$(date -u +%Y-%m-%dT%H:%M:%SZ)\")\nkubectl patch {resource} {} --namespace {} --patch \"$patch\"\n",
                shell_single_quote(name),
                shell_single_quote(ns),
            )
        }
        _ => fail("Unknown legacy Kubernetes action."),
    }
}

fn has_non_empty_str(obj: &Map<String, Value>, key: &str) -> bool {
    obj.get(key)
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

fn rewrite_legacy_secret_placeholders(
    script: &str,
    secret_names: &HashMap<String, String>,
) -> String {
    let mut out = script.to_string();
    for (old_name, new_name) in secret_names {
        let needle = format!("{{{{runbookSecrets.{old_name}}}}}");
        if out.contains(&needle) {
            let replacement = format!("{{{{global.variables.{new_name}}}}}");
            out = out.replace(&needle, &replacement);
        }
    }
    out
}

async fn filter_non_k8s_agent_runners(pool: &PgPool, runner_ids: &[Uuid]) -> Vec<Uuid> {
    if runner_ids.is_empty() {
        return Vec::new();
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "hostInfo"
           FROM "Runner"
           WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL"#,
    )
    .bind(runner_ids)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut allowed = Vec::new();
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let name: Option<String> = row.try_get("name").ok().flatten();
        let host_info: Option<Value> = row.try_get("hostInfo").ok().flatten();
        if !is_kubernetes_agent_runner_row(name.as_deref(), host_info.as_ref()) {
            allowed.push(id);
        }
    }
    allowed
}

struct NewRunbookVariable<'a> {
    project_id: Uuid,
    name: &'a str,
    description: Option<&'a str>,
    secret_plaintext: &'a str,
    is_available_to_global_runners: bool,
    created_by_user_id: Option<Uuid>,
    runner_ids: &'a [Uuid],
}

async fn insert_runbook_variable(
    pool: &PgPool,
    var: &NewRunbookVariable<'_>,
    encryption_secret: &str,
) -> Result<(), String> {
    let var_id = Uuid::new_v4();
    let encrypted = encrypt(var.secret_plaintext, encryption_secret);
    let desc = var.description.map(|d| truncate_chars(d, 500));
    sqlx::query(
        r#"INSERT INTO "RunbookVariable" (
               "_id", "version", "projectId", "runbookId", "name", "description",
               "isSecret", "secretValue", "isAvailableToGlobalRunners",
               "createdByUserId", "createdByActorType"
           ) VALUES ($1, 1, $2, NULL, $3, $4, true, $5, $6, $7, 'System')"#,
    )
    .bind(var_id)
    .bind(var.project_id)
    .bind(var.name)
    .bind(&desc)
    .bind(&encrypted)
    .bind(var.is_available_to_global_runners)
    .bind(var.created_by_user_id)
    .execute(pool)
    .await
    .map_err(|err| err.to_string())?;

    let filtered_runners = filter_non_k8s_agent_runners(pool, var.runner_ids).await;
    for runner_id in filtered_runners {
        let _ = sqlx::query(
            r#"INSERT INTO "RunbookVariableRunner" ("runbookVariableId", "runnerId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(var_id)
        .bind(runner_id)
        .execute(pool)
        .await;
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct MovedSshCredential {
    host: String,
    username: String,
    port: Option<i64>,
    sign_in_var: String,
    passphrase_var: Option<String>,
}

#[derive(Debug, Clone)]
struct MovedK8sCredential {
    kubeconfig_var: String,
}

async fn move_runbook_secrets_and_credentials_to_variables(
    pool: &PgPool,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    move_secrets: bool,
) -> Result<(), String> {
    struct LegacySecret {
        id: Uuid,
        project_id: Uuid,
        name: Option<String>,
        description: Option<String>,
        secret_value: Option<String>,
        is_global: bool,
        created_by: Option<Uuid>,
    }

    let mut secrets_by_project: HashMap<Uuid, Vec<LegacySecret>> = HashMap::new();
    let mut secret_runners: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut project_ids: HashSet<Uuid> = HashSet::new();

    if move_secrets {
        let (has_secret_table, has_secret_runner_table): (bool, bool) = sqlx::query_as(
            r#"SELECT to_regclass('"RunbookSecret"') IS NOT NULL,
                      to_regclass('"RunbookSecretRunner"') IS NOT NULL"#,
        )
        .fetch_one(pool)
        .await
        .map_err(|err| err.to_string())?;

        if has_secret_table {
            let rows = sqlx::query(
                r#"SELECT "_id", "projectId", "name", "description", "secretValue",
                          "isAvailableToGlobalRunners", "createdByUserId"
                   FROM "RunbookSecret"
                   WHERE "deletedAt" IS NULL
                   ORDER BY "projectId", "createdAt", "_id""#,
            )
            .fetch_all(pool)
            .await
            .map_err(|err| err.to_string())?;

            for row in rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                let Ok(project_id) = row.try_get::<Uuid, _>("projectId") else {
                    continue;
                };
                project_ids.insert(project_id);
                secrets_by_project
                    .entry(project_id)
                    .or_default()
                    .push(LegacySecret {
                        id,
                        project_id,
                        name: row.try_get("name").ok().flatten(),
                        description: row.try_get("description").ok().flatten(),
                        secret_value: row.try_get("secretValue").ok().flatten(),
                        is_global: row
                            .try_get::<Option<bool>, _>("isAvailableToGlobalRunners")
                            .ok()
                            .flatten()
                            .unwrap_or(false),
                        created_by: row.try_get("createdByUserId").ok().flatten(),
                    });
            }
        }
        if has_secret_runner_table {
            let links: Vec<(Uuid, Uuid)> = sqlx::query_as(
                r#"SELECT "runbookSecretId", "runnerId" FROM "RunbookSecretRunner""#,
            )
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            for (sid, rid) in links {
                secret_runners.entry(sid).or_default().push(rid);
            }
        }
    }

    let (has_cred_table, has_cred_runner_table): (bool, bool) = sqlx::query_as(
        r#"SELECT to_regclass('"RunbookCredential"') IS NOT NULL,
                  to_regclass('"RunbookCredentialRunner"') IS NOT NULL"#,
    )
    .fetch_one(pool)
    .await
    .map_err(|err| err.to_string())?;

    let runbook_rows = sqlx::query(
        r#"SELECT "_id", "projectId", "steps"
           FROM "Runbook"
           WHERE "deletedAt" IS NULL
             AND "steps" IS NOT NULL
             AND ("steps"::text LIKE '%credentialId%' OR "steps"::text LIKE '%runbookSecrets.%')
           ORDER BY "projectId", "_id""#,
    )
    .fetch_all(pool)
    .await
    .map_err(|err| err.to_string())?;

    let mut runbooks_by_project: HashMap<Uuid, Vec<(Uuid, Value)>> = HashMap::new();
    for row in runbook_rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Ok(project_id) = row.try_get::<Uuid, _>("projectId") else {
            continue;
        };
        let Some(steps) = row.try_get::<Option<Value>, _>("steps").ok().flatten() else {
            continue;
        };
        project_ids.insert(project_id);
        runbooks_by_project
            .entry(project_id)
            .or_default()
            .push((id, steps));
    }

    let mut moved_runbooks: usize = 0;

    for project_id in project_ids {
        let existing_var_names: Vec<String> = sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "name" FROM "RunbookVariable"
               WHERE "projectId" = $1 AND "runbookId" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .collect();
        let mut names = VariableNameAllocator::new(existing_var_names);
        let mut secret_name_map: HashMap<String, String> = HashMap::new();

        // 1. Move secrets
        if let Some(proj_secrets) = secrets_by_project.get(&project_id) {
            for sec in proj_secrets {
                let fallback = format!("secret-{}", &sec.id.to_string()[..8]);
                let var_name =
                    to_runbook_variable_name(sec.name.as_deref(), &fallback, RUNBOOK_VAR_MAX_LEN);
                if names.existed_before(&var_name) {
                    if let Some(orig) = sec.name.as_deref().map(str::trim).filter(|s| !s.is_empty())
                    {
                        secret_name_map.insert(orig.to_string(), var_name.clone());
                    }
                    names.take(&var_name);
                    continue;
                }
                let Some(plain) = sec.secret_value.as_deref().and_then(|raw| {
                    decrypt_maybe_encrypted(raw, encryption_secret, previous_encryption_secret)
                }) else {
                    continue;
                };
                let allocated = names.allocate(&var_name);
                let runners = secret_runners
                    .get(&sec.id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                if let Err(err) = insert_runbook_variable(
                    pool,
                    &NewRunbookVariable {
                        project_id: sec.project_id,
                        name: &allocated,
                        description: sec.description.as_deref(),
                        secret_plaintext: &plain,
                        is_available_to_global_runners: sec.is_global,
                        created_by_user_id: sec.created_by,
                        runner_ids: runners,
                    },
                    encryption_secret,
                )
                .await
                {
                    tracing::error!(secret_id = %sec.id, error = %err, "MoveRunbookSecrets: failed inserting variable");
                    continue;
                }
                if let Some(orig) = sec.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    secret_name_map.insert(orig.to_string(), allocated);
                }
            }
        }

        // 2. Collect credential IDs referenced by legacy SSH / K8s steps in this project.
        let mut cred_ids_needed: HashSet<Uuid> = HashSet::new();
        if let Some(rbs) = runbooks_by_project.get(&project_id) {
            for (_, steps) in rbs {
                if let Some(arr) = steps.as_array() {
                    for step in arr {
                        let Some(obj) = step.as_object() else {
                            continue;
                        };
                        let stype = obj.get("type").and_then(Value::as_str).unwrap_or("");
                        if !matches!(stype, "SSH" | "Kubernetes") {
                            continue;
                        }
                        if let Some(cfg) = obj.get("config").and_then(Value::as_object) {
                            if has_non_empty_str(cfg, "credentialId")
                                && !has_non_empty_str(cfg, "script")
                            {
                                if let Some(cid) = cfg
                                    .get("credentialId")
                                    .and_then(Value::as_str)
                                    .and_then(|s| Uuid::parse_str(s.trim()).ok())
                                {
                                    cred_ids_needed.insert(cid);
                                }
                            }
                        }
                    }
                }
            }
        }

        let mut ssh_creds: HashMap<Uuid, MovedSshCredential> = HashMap::new();
        let mut k8s_creds: HashMap<Uuid, MovedK8sCredential> = HashMap::new();

        if has_cred_table && !cred_ids_needed.is_empty() {
            let cid_vec: Vec<Uuid> = cred_ids_needed.into_iter().collect();
            let cred_rows = sqlx::query(
                r#"SELECT "_id", "name", "credentialType", "sshHost", "sshPort",
                          "sshUsername", "sshPrivateKey", "sshPassword", "sshPassphrase",
                          "kubernetesApiServerUrl", "kubernetesServiceAccountToken",
                          "kubernetesCaCertificate", "createdByUserId"
                   FROM "RunbookCredential"
                   WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[]) AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(&cid_vec)
            .fetch_all(pool)
            .await
            .unwrap_or_default();

            let mut cred_runners: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
            if has_cred_runner_table {
                let links: Vec<(Uuid, Uuid)> = sqlx::query_as(
                    r#"SELECT "runbookCredentialId", "runnerId"
                       FROM "RunbookCredentialRunner"
                       WHERE "runbookCredentialId" = ANY($1::uuid[])"#,
                )
                .bind(&cid_vec)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                for (cid, rid) in links {
                    cred_runners.entry(cid).or_default().push(rid);
                }
            }

            for cred in cred_rows {
                let Ok(cid) = cred.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                let cname: String = cred
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let ctype: String = cred
                    .try_get::<Option<String>, _>("credentialType")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let created_by: Option<Uuid> = cred.try_get("createdByUserId").ok().flatten();
                let runners = cred_runners.get(&cid).map(Vec::as_slice).unwrap_or(&[]);
                let fallback = format!("credential-{}", &cid.to_string()[..8]);
                let base = to_runbook_variable_name(Some(&cname), &fallback, 70);
                let desc = format!(
                    "Moved from the runbook credential \"{}\" when runbook steps started taking variables.",
                    truncate_chars(&cname, 200)
                );

                if ctype == "SSH" {
                    let host = cred
                        .try_get::<Option<String>, _>("sshHost")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let username = cred
                        .try_get::<Option<String>, _>("sshUsername")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let port: Option<i64> = cred
                        .try_get::<Option<i32>, _>("sshPort")
                        .ok()
                        .flatten()
                        .map(i64::from);
                    let priv_key = cred
                        .try_get::<Option<String>, _>("sshPrivateKey")
                        .ok()
                        .flatten()
                        .and_then(|s| {
                            decrypt_maybe_encrypted(
                                &s,
                                encryption_secret,
                                previous_encryption_secret,
                            )
                        });
                    let password = cred
                        .try_get::<Option<String>, _>("sshPassword")
                        .ok()
                        .flatten()
                        .and_then(|s| {
                            decrypt_maybe_encrypted(
                                &s,
                                encryption_secret,
                                previous_encryption_secret,
                            )
                        });
                    let (sign_in_val, suffix) = match (&priv_key, &password) {
                        (Some(k), _) => (k.as_str(), "ssh-key"),
                        (None, Some(p)) => (p.as_str(), "ssh-password"),
                        (None, None) => continue,
                    };
                    let var_name = format!("{base}-{suffix}");
                    let final_name = if names.existed_before(&var_name) {
                        names.take(&var_name);
                        var_name
                    } else {
                        let alloc = names.allocate(&var_name);
                        if insert_runbook_variable(
                            pool,
                            &NewRunbookVariable {
                                project_id,
                                name: &alloc,
                                description: Some(&desc),
                                secret_plaintext: sign_in_val,
                                is_available_to_global_runners: false,
                                created_by_user_id: created_by,
                                runner_ids: runners,
                            },
                            encryption_secret,
                        )
                        .await
                        .is_err()
                        {
                            continue;
                        }
                        alloc
                    };

                    let mut passphrase_var = None;
                    if priv_key.is_some() {
                        if let Some(passphrase) = cred
                            .try_get::<Option<String>, _>("sshPassphrase")
                            .ok()
                            .flatten()
                            .and_then(|s| {
                                decrypt_maybe_encrypted(
                                    &s,
                                    encryption_secret,
                                    previous_encryption_secret,
                                )
                            })
                        {
                            let p_name = format!("{base}-ssh-key-passphrase");
                            let p_final = if names.existed_before(&p_name) {
                                names.take(&p_name);
                                Some(p_name)
                            } else {
                                let alloc = names.allocate(&p_name);
                                insert_runbook_variable(
                                    pool,
                                    &NewRunbookVariable {
                                        project_id,
                                        name: &alloc,
                                        description: Some(&desc),
                                        secret_plaintext: &passphrase,
                                        is_available_to_global_runners: false,
                                        created_by_user_id: created_by,
                                        runner_ids: runners,
                                    },
                                    encryption_secret,
                                )
                                .await
                                .ok()
                                .map(|()| alloc)
                            };
                            passphrase_var = p_final;
                        }
                    }

                    ssh_creds.insert(
                        cid,
                        MovedSshCredential {
                            host,
                            username,
                            port,
                            sign_in_var: final_name,
                            passphrase_var,
                        },
                    );
                } else if ctype == "Kubernetes" {
                    let api_url = cred
                        .try_get::<Option<String>, _>("kubernetesApiServerUrl")
                        .ok()
                        .flatten()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    let token = cred
                        .try_get::<Option<String>, _>("kubernetesServiceAccountToken")
                        .ok()
                        .flatten()
                        .and_then(|s| {
                            decrypt_maybe_encrypted(
                                &s,
                                encryption_secret,
                                previous_encryption_secret,
                            )
                        });
                    let (Some(api_url), Some(token)) = (api_url, token) else {
                        continue;
                    };
                    let ca: Option<String> = cred.try_get("kubernetesCaCertificate").ok().flatten();
                    let kubeconfig = build_service_account_kubeconfig(
                        if cname.is_empty() { "cluster" } else { &cname },
                        &api_url,
                        &token,
                        ca.as_deref(),
                    );
                    let kc_name = format!("{base}-kubeconfig");
                    let kc_final = if names.existed_before(&kc_name) {
                        names.take(&kc_name);
                        kc_name
                    } else {
                        let alloc = names.allocate(&kc_name);
                        if insert_runbook_variable(
                            pool,
                            &NewRunbookVariable {
                                project_id,
                                name: &alloc,
                                description: Some(&desc),
                                secret_plaintext: &kubeconfig,
                                is_available_to_global_runners: false,
                                created_by_user_id: created_by,
                                runner_ids: runners,
                            },
                            encryption_secret,
                        )
                        .await
                        .is_err()
                        {
                            continue;
                        }
                        alloc
                    };
                    k8s_creds.insert(
                        cid,
                        MovedK8sCredential {
                            kubeconfig_var: kc_final,
                        },
                    );
                }
            }
        }

        // 3. Rewrite Runbook steps
        if let Some(rbs) = runbooks_by_project.get(&project_id) {
            for (runbook_id, steps) in rbs {
                let mut cloned = steps.clone();
                let mut changed = false;
                if let Some(arr) = cloned.as_array_mut() {
                    for step in arr {
                        let Some(obj) = step.as_object_mut() else {
                            continue;
                        };
                        let stype = obj
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let Some(cfg) = obj.get_mut("config").and_then(Value::as_object_mut) else {
                            continue;
                        };

                        match stype.as_str() {
                            "Bash" | "JavaScript" => {
                                if !secret_name_map.is_empty() {
                                    if let Some(script) = cfg.get("script").and_then(Value::as_str)
                                    {
                                        let next = rewrite_legacy_secret_placeholders(
                                            script,
                                            &secret_name_map,
                                        );
                                        if next != script {
                                            cfg.insert("script".to_string(), Value::String(next));
                                            changed = true;
                                        }
                                    }
                                }
                            }
                            "SSH" => {
                                if has_non_empty_str(cfg, "credentialId")
                                    && !has_non_empty_str(cfg, "script")
                                {
                                    if let Some(cid) = cfg
                                        .get("credentialId")
                                        .and_then(Value::as_str)
                                        .and_then(|s| Uuid::parse_str(s.trim()).ok())
                                    {
                                        if let Some(moved) = ssh_creds.get(&cid) {
                                            if !moved.host.is_empty() && !moved.username.is_empty()
                                            {
                                                let mut next_cfg = Map::new();
                                                next_cfg.insert(
                                                    "host".to_string(),
                                                    Value::String(moved.host.clone()),
                                                );
                                                next_cfg.insert(
                                                    "username".to_string(),
                                                    Value::String(moved.username.clone()),
                                                );
                                                if let Some(port) = moved.port.filter(|&p| p != 22)
                                                {
                                                    next_cfg
                                                        .insert("port".to_string(), json!(port));
                                                }
                                                next_cfg.insert(
                                                    "signIn".to_string(),
                                                    Value::String(format!(
                                                        "{{{{global.variables.{}}}}}",
                                                        moved.sign_in_var
                                                    )),
                                                );
                                                if let Some(pvar) = &moved.passphrase_var {
                                                    next_cfg.insert(
                                                        "passphrase".to_string(),
                                                        Value::String(format!(
                                                            "{{{{global.variables.{pvar}}}}}"
                                                        )),
                                                    );
                                                }
                                                let script = cfg
                                                    .get("command")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("")
                                                    .to_string();
                                                next_cfg.insert(
                                                    "script".to_string(),
                                                    Value::String(script),
                                                );
                                                let agent_id = cfg
                                                    .get("agentId")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("")
                                                    .to_string();
                                                next_cfg.insert(
                                                    "agentId".to_string(),
                                                    Value::String(agent_id),
                                                );
                                                if let Some(t) = cfg.get("timeoutInMs") {
                                                    next_cfg.insert(
                                                        "timeoutInMs".to_string(),
                                                        t.clone(),
                                                    );
                                                }
                                                if let Some(ct) = cfg.get("claimTimeoutInMs") {
                                                    next_cfg.insert(
                                                        "claimTimeoutInMs".to_string(),
                                                        ct.clone(),
                                                    );
                                                }
                                                *cfg = next_cfg;
                                                changed = true;
                                            }
                                        }
                                    }
                                }
                            }
                            "Kubernetes" => {
                                let legacy_keys = [
                                    "credentialId",
                                    "action",
                                    "workloadKind",
                                    "namespace",
                                    "workloadName",
                                    "replicas",
                                ];
                                if has_non_empty_str(cfg, "script") {
                                    for k in legacy_keys {
                                        if cfg.remove(k).is_some() {
                                            changed = true;
                                        }
                                    }
                                } else if has_non_empty_str(cfg, "credentialId") {
                                    if let Some(cid) = cfg
                                        .get("credentialId")
                                        .and_then(Value::as_str)
                                        .and_then(|s| Uuid::parse_str(s.trim()).ok())
                                    {
                                        if let Some(moved) = k8s_creds.get(&cid) {
                                            let script = kubectl_script_for_legacy_k8s_step(cfg);
                                            let mut next_cfg = Map::new();
                                            next_cfg.insert(
                                                "kubeconfig".to_string(),
                                                Value::String(format!(
                                                    "{{{{global.variables.{}}}}}",
                                                    moved.kubeconfig_var
                                                )),
                                            );
                                            next_cfg.insert(
                                                "script".to_string(),
                                                Value::String(script),
                                            );
                                            let agent_id = cfg
                                                .get("agentId")
                                                .and_then(Value::as_str)
                                                .unwrap_or("")
                                                .to_string();
                                            next_cfg.insert(
                                                "agentId".to_string(),
                                                Value::String(agent_id),
                                            );
                                            if let Some(t) = cfg.get("timeoutInMs") {
                                                next_cfg
                                                    .insert("timeoutInMs".to_string(), t.clone());
                                            }
                                            if let Some(ct) = cfg.get("claimTimeoutInMs") {
                                                next_cfg.insert(
                                                    "claimTimeoutInMs".to_string(),
                                                    ct.clone(),
                                                );
                                            }
                                            *cfg = next_cfg;
                                            changed = true;
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }

                if changed {
                    if let Err(err) = sqlx::query(
                        r#"UPDATE "Runbook"
                           SET "steps" = $1::jsonb,
                               "updatedAt" = now(),
                               "version" = "version" + 1
                           WHERE "_id" = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
                    )
                    .bind(&cloned)
                    .bind(runbook_id)
                    .bind(project_id)
                    .execute(pool)
                    .await
                    {
                        tracing::error!(%runbook_id, error = %err, "MoveRunbookSecretsAndCredentials: failed updating Runbook");
                    } else {
                        moved_runbooks += 1;
                    }
                }
            }
        }
    }

    tracing::info!(
        move_secrets,
        moved_runbooks,
        "MoveRunbookSecretsAndCredentialsToVariables pass completed."
    );
    Ok(())
}

async fn remove_runbook_credentials(
    pool: &PgPool,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Result<(), String> {
    // Step 1: move any remaining credential-referencing steps without touching RunbookSecret.
    if let Err(err) = move_runbook_secrets_and_credentials_to_variables(
        pool,
        encryption_secret,
        previous_encryption_secret,
        false,
    )
    .await
    {
        tracing::error!(error = %err, "RemoveRunbookCredentials: move step failed");
    }

    // Step 2: clear KubernetesCluster.aiAccessRunnerId for non-k8s-agent runners.
    match sqlx::query(
        r#"SELECT c."_id" AS "clusterId", c."aiAccessRunnerId" AS "runnerId",
                  r."name" AS "runnerName", r."hostInfo" AS "runnerHostInfo"
           FROM "KubernetesCluster" c
           JOIN "Runner" r ON r."_id" = c."aiAccessRunnerId"
           WHERE c."aiAccessRunnerId" IS NOT NULL"#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            for row in rows {
                let Ok(cluster_id) = row.try_get::<Uuid, _>("clusterId") else {
                    continue;
                };
                let Ok(runner_id) = row.try_get::<Uuid, _>("runnerId") else {
                    continue;
                };
                let name: Option<String> = row.try_get("runnerName").ok().flatten();
                let host_info: Option<Value> = row.try_get("runnerHostInfo").ok().flatten();
                if is_kubernetes_agent_runner_row(name.as_deref(), host_info.as_ref()) {
                    continue;
                }
                let _ = sqlx::query(
                    r#"UPDATE "KubernetesCluster"
                       SET "aiAccessRunnerId" = NULL, "updatedAt" = now()
                       WHERE "_id" = $1 AND "aiAccessRunnerId" = $2"#,
                )
                .bind(cluster_id)
                .bind(runner_id)
                .execute(pool)
                .await;
            }
        }
        Err(err) => {
            tracing::error!(error = %err, "RemoveRunbookCredentials: cluster_bindings step failed");
        }
    }

    // Step 3: empty legacy RunbookCredentialRunner and RunbookCredential tables if present.
    match sqlx::query_as::<_, (bool, bool)>(
        r#"SELECT to_regclass('"RunbookCredential"') IS NOT NULL,
                  to_regclass('"RunbookCredentialRunner"') IS NOT NULL"#,
    )
    .fetch_one(pool)
    .await
    {
        Ok((has_cred, has_cred_runner)) => {
            if has_cred_runner {
                if let Err(err) = sqlx::query(r#"DELETE FROM "RunbookCredentialRunner""#)
                    .execute(pool)
                    .await
                {
                    tracing::error!(error = %err, "RemoveRunbookCredentials: deleting RunbookCredentialRunner failed");
                }
            }
            if has_cred {
                if let Err(err) = sqlx::query(r#"DELETE FROM "RunbookCredential""#)
                    .execute(pool)
                    .await
                {
                    tracing::error!(error = %err, "RemoveRunbookCredentials: deleting RunbookCredential failed");
                }
            }
        }
        Err(err) => {
            tracing::error!(error = %err, "RemoveRunbookCredentials: table probe failed");
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn google_secops_run_and_poll_result_transform_moves_provider_details_and_overlap_floor() {
        let legacy = json!({
            "type": "poll",
            "windowStart": "2026-01-01T10:00:00.000Z",
            "includeNonAlertingDetections": true,
            "checks": [{ "name": "Auth Check", "status": "success", "durationMs": 12, "message": "ok" }],
            "samples": [{ "id": "d1", "ruleName": "Rule A", "detectionTime": "2026-01-01T09:55:00Z" }]
        });
        let transformed = transform_legacy_google_secops_last_poll_result(
            Some(legacy),
            Some("2026-01-01T10:00:00Z"),
        );
        assert!(transformed.is_some());
        if let Some(t) = transformed {
            assert_eq!(t["provider"], json!("google-secops"));
            assert_eq!(t["eventAttributeKey"], json!(LEGACY_GOOGLE_SECOPS_ATTR_KEY));
            assert_eq!(
                t["providerDetails"]["includeNonAlertingDetections"],
                json!(true)
            );
            assert!(t.get("includeNonAlertingDetections").is_none());
            assert_eq!(t["checks"][0]["key"], json!("auth-check"));
            assert_eq!(t["checks"][0]["status"], json!("pass"));
            assert_eq!(t["samples"][0]["title"], json!("Rule A"));
            assert_eq!(t["samples"][0]["severity"], json!("Unknown"));
            assert_eq!(t["overlapFloor"], json!("2026-01-01T10:00:00.000Z"));
        }
    }

    #[test]
    fn huntress_workflow_graph_builds_conditional_paging_nodes_and_edges() {
        let policy = Uuid::new_v4();
        let label = Uuid::new_v4();
        let graph = build_huntress_incident_workflow_graph(&HuntressWorkflowGraphInput {
            watched_organizations: Some("Acme Corp\n\nBeta LLC"),
            critical_severity_id: None,
            high_severity_id: None,
            low_severity_id: None,
            resolve_when_closes: Some(false),
            label_ids: &[label],
            on_call_policy_ids: &[policy],
            page_on_call_for: Some("critical"),
        });
        let nodes = graph["nodes"].as_array();
        let edges = graph["edges"].as_array();
        assert_eq!(nodes.map(Vec::len), Some(4));
        assert_eq!(edges.map(Vec::len), Some(3));
        assert_eq!(
            graph["nodes"][0]["data"]["arguments"]["organizations"],
            json!("Acme Corp\nBeta LLC")
        );
        assert_eq!(
            graph["nodes"][1]["data"]["arguments"]["note-instead-of-resolving"],
            json!(true)
        );
        assert_eq!(
            graph["nodes"][2]["data"]["arguments"]["operator"],
            json!("==")
        );
        assert_eq!(graph["edges"][2]["sourceHandle"], json!("yes"));
    }

    #[test]
    fn runbook_kubeconfig_and_kubectl_script_helpers_match_expected_format() {
        let kc = build_service_account_kubeconfig(
            "prod",
            "https://k8s.example.com",
            "tok123",
            Some("CERT"),
        );
        assert!(kc.contains("certificate-authority-data: Q0VSVA=="));
        assert!(kc.contains("token: \"tok123\""));

        let mut scale_cfg = Map::new();
        scale_cfg.insert("workloadKind".to_string(), json!("Deployment"));
        scale_cfg.insert("namespace".to_string(), json!("prod"));
        scale_cfg.insert("workloadName".to_string(), json!("api"));
        scale_cfg.insert("action".to_string(), json!("ScaleWorkload"));
        scale_cfg.insert("replicas".to_string(), json!(3));
        let script = kubectl_script_for_legacy_k8s_step(&scale_cfg);
        assert!(script.contains("kubectl patch deployment 'api' --namespace 'prod' --subresource scale --patch '{\"spec\":{\"replicas\":3}}'"));

        let valid_secret = format!("whsec_{}", base64_encode(&[7u8; 32]));
        assert!(is_valid_whsec_signing_secret(&valid_secret));
        assert!(!is_valid_whsec_signing_secret("whsec_short"));
    }
}
