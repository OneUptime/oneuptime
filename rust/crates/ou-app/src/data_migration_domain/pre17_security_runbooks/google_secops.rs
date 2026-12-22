//! `MoveGoogleSecOpsConnectionsToSecurityEventConnections` (#111) migration.

use super::{decrypt_maybe_encrypted, is_transient_sqlx_error, is_unique_violation};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_crypto::encrypt;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

pub(super) const GOOGLE_SECOPS_PROVIDER: &str = "google-secops";
pub(super) const LEGACY_GOOGLE_SECOPS_ATTR_KEY: &str = "oneuptime.google_secops.connection_id";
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

enum CopyConnectionOutcome {
    Copied,
    AlreadyPresent,
    Skip,
}

async fn copy_google_secops_connection(
    pool: &PgPool,
    row: &sqlx::postgres::PgRow,
    id: Uuid,
    project_id: Uuid,
    migrated_at: DateTime<Utc>,
    secrets: (&str, Option<&str>),
    not_moved_transiently: &mut Vec<Uuid>,
) -> CopyConnectionOutcome {
    let (encryption_secret, previous_encryption_secret) = secrets;
    let raw_sa: Option<String> = row.try_get("serviceAccountJson").ok().flatten();
    let Some(decrypted_sa) = raw_sa.as_deref().and_then(|raw| {
        decrypt_maybe_encrypted(raw, encryption_secret, previous_encryption_secret)
    }) else {
        tracing::error!(
            %id,
            "MoveGoogleSecOpsConnections: could not decrypt serviceAccountJson; skipping connection"
        );
        return CopyConnectionOutcome::Skip;
    };
    let secrets_json = match serde_json::to_string(&json!({
        "serviceAccountJson": decrypted_sa
    })) {
        Ok(s) => s,
        Err(_) => return CopyConnectionOutcome::Skip,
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
    let is_enabled = row.try_get::<Option<bool>, _>("isEnabled").ok().flatten() != Some(false);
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
    let last_poll_result =
        transform_legacy_google_secops_last_poll_result(last_poll_result_raw, cursor.as_deref());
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
        Ok(_) => CopyConnectionOutcome::Copied,
        Err(err) if is_unique_violation(&err) => CopyConnectionOutcome::AlreadyPresent,
        Err(err) => {
            if is_transient_sqlx_error(&err) {
                not_moved_transiently.push(id);
            } else {
                tracing::error!(%id, error = %err, "MoveGoogleSecOpsConnections: insert failed");
            }
            CopyConnectionOutcome::Skip
        }
    }
}

async fn copy_google_secops_runs(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
    migrated_at: DateTime<Utc>,
    run_history_transient_failures: &mut Vec<Uuid>,
) {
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
            return;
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

pub(super) async fn move_google_secops_connections_to_security_event_connections(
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
            match copy_google_secops_connection(
                pool,
                &row,
                id,
                project_id,
                migrated_at,
                (encryption_secret, previous_encryption_secret),
                &mut not_moved_transiently,
            )
            .await
            {
                CopyConnectionOutcome::Copied => copied_count += 1,
                CopyConnectionOutcome::AlreadyPresent => {}
                CopyConnectionOutcome::Skip => continue,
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
            copy_google_secops_runs(
                pool,
                id,
                project_id,
                migrated_at,
                &mut run_history_transient_failures,
            )
            .await;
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

#[cfg(test)]
#[path = "google_secops_tests.rs"]
mod google_secops_tests;
