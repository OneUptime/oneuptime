//! Support bundle, backup run, host checks, and address check route handlers.

use std::io::Write;

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::{json, Value};

use crate::AdminState;

use super::*;

// ---------------------------------------------------------------------------
// 16. Support Bundle (`GET` & `POST /api/admin/health/support-bundle`)
// ---------------------------------------------------------------------------

/// Parses RFC 9110 `Accept-Encoding` quality values to check whether the
/// caller accepts `gzip` (matching Express `req.acceptsEncodings("gzip")`).
pub(crate) fn accepts_gzip(headers: &HeaderMap) -> bool {
    let mut explicit_gzip: Option<f32> = None;
    let mut wildcard: Option<f32> = None;

    for raw in headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok())
    {
        for item in raw.split(',') {
            let mut parts = item.split(';');
            let Some(coding) = parts.next().map(|s| s.trim().to_ascii_lowercase()) else {
                continue;
            };
            if coding.is_empty() {
                continue;
            }
            let mut q = 1.0_f32;
            for param in parts {
                let param = param.trim();
                if let Some((k, v)) = param.split_once('=') {
                    if k.trim().eq_ignore_ascii_case("q") {
                        if let Ok(parsed) = v.trim().parse::<f32>() {
                            if parsed.is_finite() {
                                q = parsed.clamp(0.0, 1.0);
                            }
                        }
                    }
                }
            }
            if coding == "gzip" || coding == "x-gzip" {
                explicit_gzip = Some(explicit_gzip.map_or(q, |prev| prev.max(q)));
            } else if coding == "*" {
                wildcard = Some(wildcard.map_or(q, |prev| prev.max(q)));
            }
        }
    }

    match explicit_gzip {
        Some(q) => q > 0.0,
        None => wildcard.is_some_and(|q| q > 0.0),
    }
}

/// The support bundle ([`crate::support_bundle`]): every section the Support
/// Bundle page lists, as Node's held them, compressed with gzip off the async
/// runtime when the caller accepts gzip, and always marked `no-store` with
/// `Vary: Accept-Encoding` (`SupportBundleResponse.ts`).
pub(crate) async fn handle_support_bundle(
    State(state): State<AdminState>,
    headers: HeaderMap,
) -> Response {
    let bundle = crate::support_bundle::build(&state).await;
    let raw = serde_json::to_vec(&bundle).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    resp_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp_headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));

    if accepts_gzip(&headers) {
        let raw_for_gzip = raw.clone();
        let compressed = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, std::io::Error> {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(&raw_for_gzip)?;
            encoder.finish()
        })
        .await;
        match compressed {
            Ok(Ok(gzipped)) => {
                resp_headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
                if let Ok(len) = HeaderValue::from_str(&gzipped.len().to_string()) {
                    resp_headers.insert(header::CONTENT_LENGTH, len);
                }
                return (StatusCode::OK, resp_headers, gzipped).into_response();
            }
            Ok(Err(err)) => {
                tracing::error!(
                    error = %err,
                    "AdminHealth: failed to gzip support bundle; serving uncompressed JSON"
                );
            }
            Err(err) => {
                tracing::error!(
                    error = %err,
                    "AdminHealth: gzip task panicked for support bundle; serving uncompressed JSON"
                );
            }
        }
    }

    if let Ok(len) = HeaderValue::from_str(&raw.len().to_string()) {
        resp_headers.insert(header::CONTENT_LENGTH, len);
    }
    (StatusCode::OK, resp_headers, raw).into_response()
}

// ---------------------------------------------------------------------------
// 17. Cluster-Key Routes: `POST /backup-run`, `POST /host-checks`, `POST /address-check`
// ---------------------------------------------------------------------------

const HOST_CHECKS_FINDINGS_LIMIT: usize = 50;
const HOST_CHECKS_SKIPPED_LIMIT: usize = 20;

pub(super) fn host_checks_source_of_tool(tool: &str) -> &'static str {
    match tool {
        "diagnose-sh" => "cluster",
        _ => "host",
    }
}

fn read_backup_restore_seconds(value: Option<&Value>) -> Option<u64> {
    value.and_then(Value::as_u64)
}

fn read_backup_restore_outcome(value: Option<&Value>) -> Option<&'static str> {
    match value.and_then(Value::as_str) {
        Some("ok") => Some("ok"),
        Some("failed") => Some("failed"),
        Some("unchecked") => Some("unchecked"),
        _ => None,
    }
}

fn read_iso_timestamp(value: Option<&Value>) -> Option<String> {
    let raw = value.and_then(Value::as_str)?;
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc).to_rfc3339())
}

pub(super) fn merge_backup_restore_checks(
    previous_checks: Option<&Value>,
    outcome: Option<&str>,
    restore_seconds: Option<u64>,
    is_scheduled: bool,
    now_iso: &str,
) -> Option<Value> {
    let prev = previous_checks
        .and_then(Value::as_object)
        .filter(|obj| obj.get("isScheduled").and_then(Value::as_bool).is_some());

    if prev.is_none() && outcome.is_none() && !is_scheduled {
        return None;
    }

    let mut first_at = prev.and_then(|p| read_iso_timestamp(p.get("firstAt")));
    let mut passed = prev.and_then(|p| {
        let obj = p.get("passed")?.as_object()?;
        let at = read_iso_timestamp(obj.get("at"))?;
        Some(json!({
            "at": at,
            "restoreSeconds": read_backup_restore_seconds(obj.get("restoreSeconds")),
        }))
    });
    let mut not_passed = prev.and_then(|p| {
        let obj = p.get("notPassed")?.as_object()?;
        let at = read_iso_timestamp(obj.get("at"))?;
        Some(json!({
            "at": at,
            "couldNotRun": obj.get("couldNotRun").and_then(Value::as_bool).unwrap_or(false),
        }))
    });

    if let Some(outcome) = outcome {
        if first_at.is_none() {
            first_at = Some(now_iso.to_string());
        }
        if outcome == "ok" {
            passed = Some(json!({
                "at": now_iso,
                "restoreSeconds": restore_seconds,
            }));
            not_passed = None;
        } else {
            not_passed = Some(json!({
                "at": now_iso,
                "couldNotRun": outcome == "unchecked",
            }));
        }
    }

    Some(json!({
        "isScheduled": is_scheduled,
        "firstAt": first_at,
        "passed": passed,
        "notPassed": not_passed,
    }))
}

pub(super) fn is_kept_backup_run_newer(
    previous: Option<&Value>,
    run_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> bool {
    let Some(kept_at_str) = previous
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("at"))
        .and_then(Value::as_str)
    else {
        return false;
    };
    let Ok(kept_at) = DateTime::parse_from_rfc3339(kept_at_str) else {
        return false;
    };
    let kept_at_utc = kept_at.with_timezone(&Utc);
    kept_at_utc <= now && kept_at_utc > run_at
}

pub(super) fn build_backup_script_run_record(
    parsed: &Value,
    succeeded: bool,
    size_in_bytes: Option<u64>,
    finished_at: Option<DateTime<Utc>>,
    source: Option<String>,
    previous: Option<&Value>,
    now: DateTime<Utc>,
) -> (DateTime<Utc>, Value) {
    let at_dt = match finished_at {
        Some(dt) if dt <= now => dt,
        _ => now,
    };
    let at = at_dt.to_rfc3339();
    let now_iso = now.to_rfc3339();

    let verified = if succeeded {
        read_backup_restore_outcome(parsed.get("verified"))
    } else {
        None
    };
    let verify_seconds = if verified.is_some_and(|v| v != "unchecked") {
        read_backup_restore_seconds(parsed.get("verifySeconds"))
    } else {
        None
    };
    let verify_weekly = parsed.get("verifyWeekly").and_then(Value::as_bool) == Some(true);

    let restore_checks = if source.as_deref() == Some("kubernetes") {
        None
    } else {
        merge_backup_restore_checks(
            previous.and_then(|p| p.get("restoreChecks")),
            verified,
            verify_seconds,
            verify_weekly,
            &now_iso,
        )
    };

    let clickhouse = match parsed.get("clickhouse").and_then(Value::as_str) {
        Some(v @ ("ok" | "failed" | "skipped")) => Some(v),
        _ => None,
    };
    let refused = if !succeeded {
        match parsed.get("refused").and_then(Value::as_str) {
            Some("no-room") => Some("no-room"),
            _ => None,
        }
    } else {
        None
    };
    let offsite = match parsed.get("offsite").and_then(Value::as_str) {
        Some(v @ ("ok" | "failed" | "skipped" | "clickhouse-not-copied")) => Some(v),
        _ => None,
    };

    let mut obj = serde_json::Map::new();
    obj.insert("at".to_string(), json!(at));
    obj.insert("succeeded".to_string(), json!(succeeded));
    obj.insert(
        "sizeInBytes".to_string(),
        json!(if succeeded { size_in_bytes } else { None }),
    );
    if let Some(v) = clickhouse {
        obj.insert("clickhouse".to_string(), json!(v));
    } else if parsed.get("clickhouse").is_some() {
        obj.insert(
            "clickhouse".to_string(),
            parsed.get("clickhouse").cloned().unwrap_or(Value::Null),
        );
    }
    if let Some(v) = refused {
        obj.insert("refused".to_string(), json!(v));
    }
    if let Some(v) = offsite {
        obj.insert("offsite".to_string(), json!(v));
    }
    if let Some(v) = verified {
        obj.insert("verified".to_string(), json!(v));
    }
    if let Some(v) = verify_seconds {
        obj.insert("verifySeconds".to_string(), json!(v));
    }
    if verify_weekly {
        obj.insert("verifyWeekly".to_string(), json!(true));
    }
    if let Some(checks) = restore_checks {
        obj.insert("restoreChecks".to_string(), checks);
    }
    if let Some(src) = source {
        obj.insert("source".to_string(), json!(src));
    }

    (at_dt, Value::Object(obj))
}

pub(super) fn merge_host_checks_state(
    existing: Option<Value>,
    source: &str,
    mut report: Value,
) -> Value {
    let mut map = existing
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if report.get("everyMinutes").is_none_or(Value::is_null) {
        if let Some(prev_every) = map
            .get(source)
            .and_then(Value::as_object)
            .and_then(|p| p.get("everyMinutes"))
            .cloned()
        {
            if let Some(obj) = report.as_object_mut() {
                obj.insert("everyMinutes".to_string(), prev_every);
            }
        }
    }
    map.insert(source.to_string(), report);
    Value::Object(map)
}

pub(super) fn remove_host_checks_source(
    existing: Option<Value>,
    source: &str,
    tool: &str,
) -> (Value, bool) {
    let mut map = existing
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let removed_source = map.remove(source).is_some();
    let removed_tool = map.remove(tool).is_some();
    (Value::Object(map), removed_source || removed_tool)
}

pub(crate) async fn handle_post_backup_run(
    State(state): State<AdminState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return bad_data(
                &headers,
                "Say how the backup went: succeeded, true or false, and the size of the dump in bytes. When said, finishedAt is an ISO date, such as 2026-12-04T03:00:00Z, and source is kubernetes.",
            );
        }
    };

    let Some(succeeded) = parsed.get("succeeded").and_then(Value::as_bool) else {
        return bad_data(
            &headers,
            "Say how the backup went: succeeded, true or false, and the size of the dump in bytes. When said, finishedAt is an ISO date, such as 2026-12-04T03:00:00Z, and source is kubernetes.",
        );
    };

    // A size that is not a whole number of bytes is left out, and so is any size of a run that
    // failed (`readBackupScriptCheckIn`). A Kubernetes install's backups seldom know theirs.
    let size_in_bytes = parsed
        .get("sizeInBytes")
        .and_then(Value::as_u64)
        .filter(|_| succeeded);

    let finished_at = match parsed.get("finishedAt") {
        Some(Value::String(raw)) => match DateTime::parse_from_rfc3339(raw) {
            Ok(dt) => Some(dt.with_timezone(&Utc)),
            Err(_) => {
                return bad_data(
                    &headers,
                    "finishedAt must be a valid ISO-8601 timestamp (e.g. 2026-12-04T03:00:00Z).",
                );
            }
        },
        Some(Value::Null) | None => None,
        _ => {
            return bad_data(
                &headers,
                "finishedAt must be a valid ISO-8601 timestamp (e.g. 2026-12-04T03:00:00Z).",
            );
        }
    };

    let source = match parsed.get("source") {
        Some(Value::String(s)) if s == "kubernetes" || s == "docker-compose" => Some(s.clone()),
        Some(Value::Null) | None => None,
        _ => {
            return bad_data(
                &headers,
                "When said, source must be kubernetes or docker-compose.",
            );
        }
    };

    let now = Utc::now();
    let previous = match state.postgres_pool() {
        Some(pool) => match sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT "backupScriptLastRun" FROM "GlobalConfig" WHERE "_id" = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL"#,
        )
        .fetch_optional(pool)
        .await
        {
            Ok(opt) => opt.flatten().or_else(|| state.last_backup_run()),
            Err(err) => {
                tracing::warn!(error = %err, "Backups: could not read previous backupScriptLastRun; restore checks start again.");
                state.last_backup_run()
            }
        },
        None => state.last_backup_run(),
    };

    let (run_at, mut record) = build_backup_script_run_record(
        &parsed,
        succeeded,
        size_in_bytes,
        finished_at,
        source,
        previous.as_ref(),
        now,
    );
    // The release that took it. One before 18.8.0 named none, and had another command for this (#18753).
    record["release"] = json!(state.app_version());

    if is_kept_backup_run_newer(previous.as_ref(), run_at, now) {
        if let Some(prev) = previous {
            let prev_at = prev
                .get("at")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let prev_succeeded = prev
                .get("succeeded")
                .and_then(Value::as_bool)
                .unwrap_or(succeeded);
            return json_ok(json!({
                "recorded": true,
                "at": prev_at,
                "succeeded": prev_succeeded,
            }));
        }
    }

    if let Some(pool) = state.postgres_pool() {
        if let Err(err) = sqlx::query(
            r#"UPDATE "GlobalConfig" SET "backupScriptLastRun" = $1, "updatedAt" = NOW() WHERE "deletedAt" IS NULL"#,
        )
        .bind(&record)
        .execute(pool)
        .await
        {
            tracing::error!(error = %err, "failed to persist backupScriptLastRun to GlobalConfig");
            return server_error(&headers, "Failed to save backup check-in.");
        }
    }

    state.set_last_backup_run(record.clone());

    json_ok(json!({
        "recorded": true,
        "at": record["at"],
        "succeeded": succeeded,
    }))
}

pub(crate) async fn handle_post_host_checks(
    State(state): State<AdminState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return bad_data(
                &headers,
                "Send the doctor's report as { everyMinutes, report } or { stopped: true, tool }.",
            );
        }
    };

    if parsed.get("stopped").and_then(Value::as_bool) == Some(true) {
        let Some(tool) = parsed
            .get("tool")
            .and_then(Value::as_str)
            .filter(|t| ALLOWED_HOST_CHECK_TOOLS.contains(t))
        else {
            return bad_data(
                &headers,
                "When stopped is true, tool must be npm-run-doctor, diagnose-sh, or quickstart-doctor.",
            );
        };
        let source_key = host_checks_source_of_tool(tool);
        let mut forgotten = state.forget_host_check(tool) | state.forget_host_check(source_key);
        if let Some(pool) = state.postgres_pool() {
            let existing: Option<Value> = match sqlx::query_scalar::<_, Option<Value>>(
                r#"SELECT "hostChecks" FROM "GlobalConfig" WHERE "_id" = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL"#,
            )
            .fetch_optional(pool)
            .await
            {
                Ok(opt) => opt.flatten(),
                Err(err) => {
                    tracing::error!(error = %err, "failed to read hostChecks from GlobalConfig");
                    return server_error(&headers, "Failed to update host checks.");
                }
            };
            let (updated, removed_db) = remove_host_checks_source(existing, source_key, tool);
            if removed_db {
                if let Err(err) = sqlx::query(
                    r#"UPDATE "GlobalConfig" SET "hostChecks" = $1, "updatedAt" = NOW() WHERE "deletedAt" IS NULL"#,
                )
                .bind(&updated)
                .execute(pool)
                .await
                {
                    tracing::error!(error = %err, "failed to persist hostChecks removal to GlobalConfig");
                    return server_error(&headers, "Failed to update host checks.");
                }
                forgotten = true;
            }
        }
        return json_ok(json!({
            "source": tool,
            "forgotten": forgotten,
        }));
    }

    let every_minutes = match parsed.get("everyMinutes") {
        Some(Value::Null) | None => None,
        Some(Value::Number(n)) => match n.as_i64() {
            Some(v) if ALLOWED_HOST_CHECKS_INTERVALS.contains(&v) => Some(v),
            _ => {
                return bad_data(
                    &headers,
                    "everyMinutes must be one of the allowed doctor schedule intervals, or null.",
                );
            }
        },
        _ => {
            return bad_data(
                &headers,
                "everyMinutes must be one of the allowed doctor schedule intervals, or null.",
            );
        }
    };

    let Some(report) = parsed.get("report").and_then(Value::as_object) else {
        return bad_data(
            &headers,
            "Send the doctor's report as { everyMinutes, report }: report must be an object with schemaVersion 1.",
        );
    };

    if report.get("schemaVersion").and_then(Value::as_i64) != Some(1) {
        return bad_data(&headers, "report.schemaVersion must be 1.");
    }

    let tool = report
        .get("tool")
        .and_then(Value::as_str)
        .filter(|t| ALLOWED_HOST_CHECK_TOOLS.contains(t))
        .unwrap_or("npm-run-doctor");
    let source_key = host_checks_source_of_tool(tool);

    // Strip details (which can hold log lines) when keeping host-check findings.
    let kept_findings: Vec<Value> = report
        .get("findings")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|item| {
                    item.get("source")
                        .and_then(Value::as_str)
                        .is_none_or(|s| s == "host")
                })
                .filter_map(|item| {
                    let level = item.get("level").and_then(Value::as_str)?;
                    if level != "fix" && level != "warn" {
                        return None;
                    }
                    Some(json!({
                        "id": item.get("id").and_then(Value::as_str).unwrap_or("unknown"),
                        "level": level,
                        "component": item.get("component").and_then(Value::as_str),
                        "title": item.get("title").and_then(Value::as_str).unwrap_or(""),
                        "fix": item.get("fix").and_then(Value::as_str),
                    }))
                })
                .take(HOST_CHECKS_FINDINGS_LIMIT)
                .collect()
        })
        .unwrap_or_default();

    let kept_skipped: Vec<Value> = report
        .get("skipped")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|item| {
                    item.get("source")
                        .and_then(Value::as_str)
                        .is_none_or(|s| s == "host")
                })
                .filter_map(|item| {
                    let id = item.get("id").and_then(Value::as_str)?;
                    // Its sentence and its fix, as the page says them (#22232). A check a
                    // report only names did not run either, so it is kept without them.
                    Some(json!({
                        "id": id,
                        "component": item.get("component").and_then(Value::as_str),
                        "title": item.get("title").and_then(Value::as_str),
                        "fix": item.get("fix").and_then(Value::as_str),
                    }))
                })
                .take(HOST_CHECKS_SKIPPED_LIMIT)
                .collect()
        })
        .unwrap_or_default();

    let received_at = Utc::now().to_rfc3339();
    let checked_at =
        read_iso_timestamp(report.get("checkedAt")).unwrap_or_else(|| received_at.clone());
    let findings_count = kept_findings.len();
    let report_entry = json!({
        "source": source_key,
        "receivedAt": received_at,
        "checkedAt": checked_at,
        "everyMinutes": every_minutes,
        "findings": kept_findings,
        "skipped": kept_skipped,
    });

    if let Some(pool) = state.postgres_pool() {
        let existing: Option<Value> = match sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT "hostChecks" FROM "GlobalConfig" WHERE "_id" = '00000000-0000-0000-0000-000000000000' AND "deletedAt" IS NULL"#,
        )
        .fetch_optional(pool)
        .await
        {
            Ok(opt) => opt.flatten(),
            Err(err) => {
                tracing::error!(error = %err, "failed to read hostChecks from GlobalConfig");
                return server_error(&headers, "Failed to save host checks.");
            }
        };
        let merged = merge_host_checks_state(existing, source_key, report_entry.clone());
        if let Err(err) = sqlx::query(
            r#"UPDATE "GlobalConfig" SET "hostChecks" = $1, "updatedAt" = NOW() WHERE "deletedAt" IS NULL"#,
        )
        .bind(&merged)
        .execute(pool)
        .await
        {
            tracing::error!(error = %err, "failed to persist hostChecks to GlobalConfig");
            return server_error(&headers, "Failed to save host checks.");
        }
    }

    state.record_host_check(source_key, report_entry);

    json_ok(json!({
        "received": true,
        "source": tool,
        "receivedAt": received_at,
        "findings": findings_count,
    }))
}

/// `{ result, findings }`: what the address check found, and what it found
/// wrong, as OneUptime Health words it (`getAddressCheckAnswer`).
pub(super) fn address_check_answer(
    state: &AdminState,
    result: Option<&crate::address_check::AddressCheckResult>,
) -> Value {
    let findings = crate::address_check_findings::address_check_findings(
        result,
        state.health_settings().install_kind,
    );
    json!({
        "result": result,
        "findings": findings,
    })
}

/// `POST /api/admin/health/address-check`, with the cluster key: `npm run
/// doctor` and diagnose.sh ask the server to open `HTTP_PROTOCOL://HOST` as a
/// visitor does - through the proxy, the load balancer or the CDN in front of
/// it - and to say what did not get through, kept for a day. The answer
/// carries what the check found, and its findings with the fix of the proxy it
/// named: each caller prints them as they are, so all say the same thing in
/// the same words (`answerAddressCheck`).
pub(crate) async fn handle_post_address_check(
    State(state): State<AdminState>,
    headers: HeaderMap,
) -> Response {
    let Some(result) = run_address_check(&state).await else {
        return server_error(&headers, "The address check cannot run in this process.");
    };
    json_ok(address_check_answer(&state, Some(&result)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_gzip_backup_merge_and_host_checks_helpers_cover_all_branches() {
        let mut h = HeaderMap::new();
        assert!(!accepts_gzip(&h));
        h.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("deflate, , gzip;q=0"),
        );
        assert!(!accepts_gzip(&h));
        h.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("x-gzip;q=0.5, *;q=0"),
        );
        assert!(accepts_gzip(&h));
        h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("*;q=0.8"));
        assert!(accepts_gzip(&h));

        assert_eq!(host_checks_source_of_tool("diagnose-sh"), "cluster");
        assert_eq!(host_checks_source_of_tool("npm-run-doctor"), "host");

        let now = Utc::now();
        let now_iso = now.to_rfc3339();
        let earlier_iso = (now - chrono::Duration::hours(2)).to_rfc3339();
        assert_eq!(
            merge_backup_restore_checks(None, None, None, false, &now_iso),
            None
        );
        let after_ok = merge_backup_restore_checks(
            Some(&json!({
                "isScheduled": true,
                "firstAt": earlier_iso,
                "notPassed": { "at": earlier_iso, "couldNotRun": true }
            })),
            Some("ok"),
            Some(42),
            true,
            &now_iso,
        );
        assert_eq!(
            after_ok
                .as_ref()
                .and_then(|v| v["passed"]["restoreSeconds"].as_u64()),
            Some(42)
        );
        assert_eq!(
            after_ok.as_ref().map(|v| &v["notPassed"]),
            Some(&Value::Null)
        );

        let after_unchecked =
            merge_backup_restore_checks(after_ok.as_ref(), Some("unchecked"), None, true, &now_iso);
        assert_eq!(
            after_unchecked
                .as_ref()
                .and_then(|v| v["notPassed"]["couldNotRun"].as_bool()),
            Some(true)
        );

        assert!(!is_kept_backup_run_newer(None, now, now));
        assert!(!is_kept_backup_run_newer(
            Some(&json!({ "at": "not-a-date" })),
            now,
            now
        ));
        assert!(is_kept_backup_run_newer(
            Some(&json!({ "at": now_iso })),
            now - chrono::Duration::minutes(10),
            now
        ));

        let (_, k8s_rec) = build_backup_script_run_record(
            &json!({
                "clickhouse": "ok",
                "offsite": "clickhouse-not-copied",
                "verified": "ok",
                "verifySeconds": 15,
                "verifyWeekly": true
            }),
            true,
            Some(1024),
            Some(now - chrono::Duration::seconds(5)),
            Some("kubernetes".to_string()),
            None,
            now,
        );
        assert_eq!(k8s_rec["clickhouse"], json!("ok"));
        assert_eq!(k8s_rec["offsite"], json!("clickhouse-not-copied"));
        assert_eq!(k8s_rec["verifySeconds"], json!(15));
        assert!(k8s_rec.get("restoreChecks").is_none());

        let (_, fail_rec) = build_backup_script_run_record(
            &json!({ "clickhouse": "custom", "refused": "no-room" }),
            false,
            Some(999),
            None,
            Some("docker-compose".to_string()),
            None,
            now,
        );
        assert_eq!(fail_rec["sizeInBytes"], Value::Null);
        assert_eq!(fail_rec["refused"], json!("no-room"));
        assert_eq!(fail_rec["clickhouse"], json!("custom"));

        let merged = merge_host_checks_state(
            Some(json!({ "host": { "everyMinutes": 15 } })),
            "host",
            json!({ "everyMinutes": null, "findings": [] }),
        );
        assert_eq!(merged["host"]["everyMinutes"], json!(15));
        let (after_rm, removed) = remove_host_checks_source(Some(merged), "host", "npm-run-doctor");
        assert!(removed);
        assert!(after_rm.get("host").is_none());
    }
}
