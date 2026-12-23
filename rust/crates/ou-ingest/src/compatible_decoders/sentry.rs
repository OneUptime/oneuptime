//! Sentry Full OTLP Translator (Errors, Transactions, Logs, Check-Ins, Feedback).

use crate::otlp_bridge::{datetime_to_unix_nano, kv_double, kv_str};
use chrono::{DateTime, Utc};
use ou_telemetry::otlp_codec::{
    canonical_severity_text_for_number, log_severity_number_from_text, AnyValue,
    InstrumentationScope, KeyValue, OtlpLogRecord, OtlpLogsRequest, OtlpProfile, OtlpProfileSample,
    OtlpProfilesRequest, OtlpResource, OtlpSpan, OtlpSpanEvent, OtlpTracesRequest, ProfileFunction,
    ProfileKeyValueAndUnit, ProfileLine, ProfileLink, ProfileLocation, ProfileStack,
    ProfileValueType, ProfilesDictionary, ResourceLogs, ResourceProfiles, ResourceSpans, ScopeLogs,
    ScopeProfiles, ScopeSpans,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

// ============================================================================
// 4. Sentry Full OTLP Translator (Errors, Transactions + Child Spans, Logs, Check-ins, Feedback, Spans, Profiles)
// ============================================================================

/// Result of translating a Sentry envelope or `/store` event into OTLP traces, logs, and profiles.
#[derive(Debug, Default)]
pub struct DecodedSentryPayload {
    /// Envelope/event ID returned in `{"id": "..."}` (if any).
    pub event_id: Option<String>,
    /// Translated OTLP traces (error spans with `"exception"` events, transactions + child spans, span items).
    pub traces: OtlpTracesRequest,
    /// Translated OTLP logs (message events, Sentry log items, cron check-ins, user feedback).
    pub logs: OtlpLogsRequest,
    /// Translated OTLP profiles (`profile` and `profile_chunk` envelope items).
    pub profiles: OtlpProfilesRequest,
    /// Map of transaction `event_id` -> `(trace_id, root_span_id)` for profile correlation.
    pub(crate) transaction_spans: HashMap<String, (String, String)>,
}

/// Normalizes a hex ID (stripping hyphens, lowercasing, zero-padding to `len`).
/// Returns `None` if empty, non-hex, too long, or all zeros.
pub fn normalize_hex_id(raw: &str, len: usize) -> Option<String> {
    let stripped: String = raw.trim().chars().filter(|&c| c != '-').collect();
    if stripped.is_empty()
        || stripped.len() > len
        || !stripped.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let lower = stripped.to_ascii_lowercase();
    let padded = format!("{lower:0>len$}");
    padded.bytes().any(|b| b != b'0').then_some(padded)
}

fn sentry_timestamp_ns(value: Option<&Value>, fallback_ns: u64) -> u64 {
    match value {
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|secs| (secs * 1_000_000_000.0) as u64)
            .unwrap_or(fallback_ns),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
                datetime_to_unix_nano(dt.with_timezone(&Utc))
            } else if let Ok(secs) = trimmed.parse::<f64>() {
                if secs.is_finite() && secs > 0.0 {
                    (secs * 1_000_000_000.0) as u64
                } else {
                    fallback_ns
                }
            } else {
                fallback_ns
            }
        }
        _ => fallback_ns,
    }
}

fn sentry_service_resource(ev: &Value, env_hdr: Option<&Value>) -> OtlpResource {
    let mut attrs = Vec::new();
    let release = ev
        .get("release")
        .and_then(Value::as_str)
        .or_else(|| {
            env_hdr
                .and_then(|h| h.get("release"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let environment = ev
        .get("environment")
        .and_then(Value::as_str)
        .or_else(|| {
            env_hdr
                .and_then(|h| h.get("environment"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let server_name = ev
        .get("server_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let tag_service = ev.get("tags").and_then(Value::as_object).and_then(|tags| {
        tags.get("service.name")
            .or_else(|| tags.get("service"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    });
    let release_service = release
        .and_then(|r| r.split_once('@'))
        .map(|(name, _)| name.trim())
        .filter(|s| !s.is_empty());

    if let Some(svc) = tag_service.or(release_service) {
        attrs.push(kv_str("service.name", svc));
    }
    if let Some(rel) = release {
        attrs.push(kv_str("service.version", rel));
    }
    if let Some(env) = environment {
        attrs.push(kv_str("deployment.environment.name", env));
    }
    if let Some(host) = server_name {
        attrs.push(kv_str("host.name", host));
    }
    OtlpResource {
        attributes: attrs,
        dropped_attributes_count: 0,
    }
}

fn format_sentry_stacktrace(stacktrace: Option<&Value>) -> String {
    let Some(frames) = stacktrace
        .and_then(|s| s.get("frames"))
        .and_then(Value::as_array)
    else {
        return String::new();
    };
    let mut lines = Vec::with_capacity(frames.len());
    // Sentry orders frames oldest-first; display newest-first (standard traceback order)
    for frame in frames.iter().rev() {
        let func = frame
            .get("function")
            .and_then(Value::as_str)
            .unwrap_or("<anonymous>");
        let file = frame
            .get("filename")
            .or_else(|| frame.get("abs_path"))
            .and_then(Value::as_str)
            .unwrap_or("<unknown>");
        let lineno = frame.get("lineno").and_then(Value::as_i64);
        let colno = frame.get("colno").and_then(Value::as_i64);
        let loc = match (lineno, colno) {
            (Some(l), Some(c)) => format!("{file}:{l}:{c}"),
            (Some(l), None) => format!("{file}:{l}"),
            _ => file.to_string(),
        };
        lines.push(format!("    at {func} ({loc})"));
    }
    lines.join("\n")
}

fn append_sentry_common_attrs(ev: &Value, attrs: &mut Vec<KeyValue>) {
    if let Some(eid) = ev.get("event_id").and_then(Value::as_str) {
        attrs.push(kv_str("sentry.event_id", eid));
    }
    if let Some(platform) = ev.get("platform").and_then(Value::as_str) {
        attrs.push(kv_str("sentry.platform", platform));
    }
    if let Some(rel) = ev.get("release").and_then(Value::as_str) {
        attrs.push(kv_str("sentry.release", rel));
    }
    if let Some(env) = ev.get("environment").and_then(Value::as_str) {
        attrs.push(kv_str("sentry.environment", env));
    }
    if let Some(tags) = ev.get("tags").and_then(Value::as_object) {
        for (k, v) in tags {
            if let Some(s) = v.as_str() {
                attrs.push(kv_str(k, s));
            } else if !v.is_null() {
                attrs.push(kv_str(k, v.to_string()));
            }
        }
    }
}

/// Translates a single Sentry event JSON object (error, transaction, or message) into OTLP spans/logs.
pub fn translate_sentry_event_value(
    ev: &Value,
    env_hdr: Option<&Value>,
    now: DateTime<Utc>,
    out: &mut DecodedSentryPayload,
) {
    let now_ns = datetime_to_unix_nano(now);
    let resource = sentry_service_resource(ev, env_hdr);

    if ev.get("type").and_then(Value::as_str) == Some("transaction") {
        translate_sentry_transaction(ev, resource, now_ns, out);
        return;
    }

    if let Some(values) = ev
        .get("exception")
        .and_then(|e| e.get("values"))
        .and_then(Value::as_array)
        .filter(|v| !v.is_empty())
    {
        let ts_ns = sentry_timestamp_ns(ev.get("timestamp"), now_ns);
        let trace_ctx = ev.get("contexts").and_then(|c| c.get("trace"));
        let trace_id = trace_ctx
            .and_then(|t| t.get("trace_id"))
            .and_then(Value::as_str)
            .and_then(|s| normalize_hex_id(s, 32))
            .unwrap_or_else(|| Uuid::new_v4().simple().to_string());
        let parent_span_id = trace_ctx
            .and_then(|t| t.get("span_id"))
            .and_then(Value::as_str)
            .and_then(|s| normalize_hex_id(s, 16))
            .unwrap_or_default();
        let span_id = Uuid::new_v4().simple().to_string()[..16].to_string();

        let mut attrs = Vec::new();
        append_sentry_common_attrs(ev, &mut attrs);
        let mut events = Vec::with_capacity(values.len());
        let mut first_name = "Sentry Exception".to_string();

        for (i, exc) in values.iter().enumerate() {
            let exc_type = exc.get("type").and_then(Value::as_str).unwrap_or("Error");
            let exc_val = exc.get("value").and_then(Value::as_str).unwrap_or("");
            if i == 0 {
                first_name = if exc_val.is_empty() {
                    exc_type.to_string()
                } else {
                    format!("{exc_type}: {exc_val}")
                };
            }
            let stack = format_sentry_stacktrace(exc.get("stacktrace"));
            let mut ev_attrs = vec![
                kv_str("exception.type", exc_type),
                kv_str("exception.message", exc_val),
            ];
            if !stack.is_empty() {
                ev_attrs.push(kv_str("exception.stacktrace", stack));
            }
            events.push(OtlpSpanEvent {
                time_unix_nano: ts_ns,
                name: "exception".to_string(),
                attributes: ev_attrs,
                dropped_attributes_count: 0,
            });
        }

        let span = OtlpSpan {
            trace_id,
            span_id,
            trace_state: String::new(),
            parent_span_id,
            flags: 0,
            name: first_name,
            kind: 1,
            start_time_unix_nano: ts_ns,
            end_time_unix_nano: ts_ns,
            attributes: attrs,
            dropped_attributes_count: 0,
            events,
            links: Vec::new(),
            status_code: 2, // Error
            status_message: String::new(),
        };
        push_sentry_spans(out, resource, vec![span]);
        return;
    }

    // Message / generic event -> OTLP LogRecord
    let ts_ns = sentry_timestamp_ns(ev.get("timestamp"), now_ns);
    let msg = ev
        .get("message")
        .and_then(|m| {
            m.as_str()
                .or_else(|| m.get("formatted").and_then(Value::as_str))
        })
        .unwrap_or("Sentry event");
    let level_raw = ev.get("level").and_then(Value::as_str).unwrap_or("info");
    let sev_num = log_severity_number_from_text(level_raw).max(1);
    let sev_text = canonical_severity_text_for_number(sev_num).to_string();
    let trace_ctx = ev.get("contexts").and_then(|c| c.get("trace"));
    let trace_id = trace_ctx
        .and_then(|t| t.get("trace_id"))
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 32))
        .unwrap_or_default();
    let span_id = trace_ctx
        .and_then(|t| t.get("span_id"))
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 16))
        .unwrap_or_default();

    let mut attrs = Vec::new();
    append_sentry_common_attrs(ev, &mut attrs);
    let record = OtlpLogRecord {
        time_unix_nano: ts_ns,
        observed_time_unix_nano: now_ns,
        severity_number: sev_num,
        severity_text: sev_text,
        body: Some(AnyValue::String(msg.to_string())),
        attributes: attrs,
        dropped_attributes_count: 0,
        flags: 0,
        trace_id,
        span_id,
        event_name: String::new(),
    };
    push_sentry_logs(out, resource, vec![record]);
}

fn translate_sentry_transaction(
    tx: &Value,
    resource: OtlpResource,
    now_ns: u64,
    out: &mut DecodedSentryPayload,
) {
    let tx_name = tx
        .get("transaction")
        .and_then(Value::as_str)
        .unwrap_or("sentry.transaction")
        .to_string();
    let trace_ctx = tx.get("contexts").and_then(|c| c.get("trace"));
    let trace_id = trace_ctx
        .and_then(|t| t.get("trace_id"))
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 32))
        .unwrap_or_else(|| Uuid::new_v4().simple().to_string());
    let root_span_id = trace_ctx
        .and_then(|t| t.get("span_id"))
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 16))
        .unwrap_or_else(|| Uuid::new_v4().simple().to_string()[..16].to_string());
    let root_parent_id = trace_ctx
        .and_then(|t| t.get("parent_span_id"))
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 16))
        .unwrap_or_default();
    let start_ns = sentry_timestamp_ns(tx.get("start_timestamp"), now_ns);
    let end_ns = sentry_timestamp_ns(tx.get("timestamp"), start_ns).max(start_ns);
    let root_status_str = trace_ctx
        .and_then(|t| t.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let root_status_code = sentry_span_status(root_status_str);

    let mut root_attrs = Vec::new();
    append_sentry_common_attrs(tx, &mut root_attrs);
    if let Some(op) = trace_ctx.and_then(|t| t.get("op")).and_then(Value::as_str) {
        root_attrs.push(kv_str("sentry.op", op));
    }

    let mut spans = Vec::new();
    if let Some(tx_id) = tx
        .get("event_id")
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 32))
    {
        out.transaction_spans
            .insert(tx_id, (trace_id.clone(), root_span_id.clone()));
    }
    spans.push(OtlpSpan {
        trace_id: trace_id.clone(),
        span_id: root_span_id.clone(),
        trace_state: String::new(),
        parent_span_id: root_parent_id,
        flags: 0,
        name: tx_name,
        kind: 2, // Server / transaction root
        start_time_unix_nano: start_ns,
        end_time_unix_nano: end_ns,
        attributes: root_attrs,
        dropped_attributes_count: 0,
        events: Vec::new(),
        links: Vec::new(),
        status_code: root_status_code,
        status_message: String::new(),
    });

    // Emit every child span in `tx.spans[]`!
    if let Some(children) = tx.get("spans").and_then(Value::as_array) {
        for child in children {
            let Some(cobj) = child.as_object() else {
                continue;
            };
            let c_span_id = cobj
                .get("span_id")
                .and_then(Value::as_str)
                .and_then(|s| normalize_hex_id(s, 16))
                .unwrap_or_else(|| Uuid::new_v4().simple().to_string()[..16].to_string());
            let c_parent_id = cobj
                .get("parent_span_id")
                .and_then(Value::as_str)
                .and_then(|s| normalize_hex_id(s, 16))
                .unwrap_or_else(|| root_span_id.clone());
            let c_op = cobj.get("op").and_then(Value::as_str).unwrap_or("");
            let c_desc = cobj
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let c_name = if !c_desc.is_empty() {
                c_desc.to_string()
            } else if !c_op.is_empty() {
                c_op.to_string()
            } else {
                "sentry.span".to_string()
            };
            let c_start = sentry_timestamp_ns(cobj.get("start_timestamp"), start_ns);
            let c_end = sentry_timestamp_ns(cobj.get("timestamp"), c_start).max(c_start);
            let c_status = cobj
                .get("status")
                .and_then(Value::as_str)
                .map(sentry_span_status)
                .unwrap_or(0);
            let mut c_attrs = Vec::new();
            if !c_op.is_empty() {
                c_attrs.push(kv_str("sentry.op", c_op));
            }
            if let Some(data) = cobj.get("data").and_then(Value::as_object) {
                for (k, v) in data {
                    if let Some(s) = v.as_str() {
                        c_attrs.push(kv_str(k, s));
                    } else if let Some(n) = v.as_f64() {
                        c_attrs.push(kv_double(k, n));
                    } else if !v.is_null() {
                        c_attrs.push(kv_str(k, v.to_string()));
                    }
                }
            }
            spans.push(OtlpSpan {
                trace_id: trace_id.clone(),
                span_id: c_span_id,
                trace_state: String::new(),
                parent_span_id: c_parent_id,
                flags: 0,
                name: c_name,
                kind: 3, // Client/internal child span
                start_time_unix_nano: c_start,
                end_time_unix_nano: c_end,
                attributes: c_attrs,
                dropped_attributes_count: 0,
                events: Vec::new(),
                links: Vec::new(),
                status_code: c_status,
                status_message: String::new(),
            });
        }
    }

    push_sentry_spans(out, resource, spans);
}

fn sentry_span_status(status: &str) -> i32 {
    match status.trim().to_ascii_lowercase().as_str() {
        "" => 0,
        "ok" => 1,
        _ => 2,
    }
}

/// Translates Sentry envelope `"log"` item (`{"items": [...]}`).
pub fn translate_sentry_log_item(
    payload: &Value,
    env_hdr: Option<&Value>,
    now: DateTime<Utc>,
    out: &mut DecodedSentryPayload,
) {
    let now_ns = datetime_to_unix_nano(now);
    let resource = sentry_service_resource(payload, env_hdr);
    let Some(items) = payload.get("items").and_then(Value::as_array) else {
        return;
    };
    let mut records = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let ts_ns = sentry_timestamp_ns(obj.get("timestamp"), now_ns);
        let sev_num = obj
            .get("severity_number")
            .and_then(Value::as_i64)
            .map(|n| n.clamp(0, 24) as i32)
            .filter(|&n| n > 0)
            .unwrap_or_else(|| {
                let lvl = obj.get("level").and_then(Value::as_str).unwrap_or("info");
                log_severity_number_from_text(lvl).max(9)
            });
        let sev_text = canonical_severity_text_for_number(sev_num).to_string();
        let body = obj
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let trace_id = obj
            .get("trace_id")
            .and_then(Value::as_str)
            .and_then(|s| normalize_hex_id(s, 32))
            .unwrap_or_default();
        let mut attrs = Vec::new();
        if let Some(a_obj) = obj.get("attributes").and_then(Value::as_object) {
            for (k, v) in a_obj {
                let val_str = v
                    .get("value")
                    .and_then(|inner| {
                        inner
                            .as_str()
                            .map(ToString::to_string)
                            .or_else(|| Some(inner.to_string()))
                    })
                    .or_else(|| v.as_str().map(ToString::to_string))
                    .unwrap_or_else(|| v.to_string());
                attrs.push(kv_str(k, val_str));
            }
        }
        records.push(OtlpLogRecord {
            time_unix_nano: ts_ns,
            observed_time_unix_nano: now_ns,
            severity_number: sev_num,
            severity_text: sev_text,
            body: Some(AnyValue::String(body)),
            attributes: attrs,
            dropped_attributes_count: 0,
            flags: 0,
            trace_id,
            span_id: String::new(),
            event_name: String::new(),
        });
    }
    if !records.is_empty() {
        push_sentry_logs(out, resource, records);
    }
}

/// Translates Sentry envelope `"check_in"` (Sentry Crons) into an OTLP log record.
pub fn translate_sentry_check_in(
    payload: &Value,
    env_hdr: Option<&Value>,
    now: DateTime<Utc>,
    out: &mut DecodedSentryPayload,
) {
    let now_ns = datetime_to_unix_nano(now);
    let resource = sentry_service_resource(payload, env_hdr);
    let slug = payload
        .get("monitor_slug")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let status = payload
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("ok");
    let is_error = matches!(
        status.to_ascii_lowercase().as_str(),
        "error" | "missed" | "timeout"
    );
    let sev_num = if is_error { 17 } else { 9 };
    let mut attrs = vec![
        kv_str("sentry.monitor.slug", slug),
        kv_str("sentry.check_in.status", status),
    ];
    if let Some(id) = payload.get("check_in_id").and_then(Value::as_str) {
        attrs.push(kv_str("sentry.check_in.id", id));
    }
    if let Some(dur) = payload.get("duration").and_then(Value::as_f64) {
        attrs.push(kv_double("sentry.check_in.duration", dur));
    }
    let record = OtlpLogRecord {
        time_unix_nano: now_ns,
        observed_time_unix_nano: now_ns,
        severity_number: sev_num,
        severity_text: canonical_severity_text_for_number(sev_num).to_string(),
        body: Some(AnyValue::String(format!("Cron check-in {slug}: {status}"))),
        attributes: attrs,
        dropped_attributes_count: 0,
        flags: 0,
        trace_id: String::new(),
        span_id: String::new(),
        event_name: "sentry.check_in".to_string(),
    };
    push_sentry_logs(out, resource, vec![record]);
}

/// Translates Sentry envelope `"feedback"` / `"user_report"` into an OTLP log record.
pub fn translate_sentry_feedback(
    payload: &Value,
    env_hdr: Option<&Value>,
    now: DateTime<Utc>,
    out: &mut DecodedSentryPayload,
) {
    let now_ns = datetime_to_unix_nano(now);
    let resource = sentry_service_resource(payload, env_hdr);
    let feedback_ctx = payload.get("contexts").and_then(|c| c.get("feedback"));
    let msg = feedback_ctx
        .and_then(|f| f.get("message"))
        .or_else(|| payload.get("comments"))
        .or_else(|| payload.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("User feedback");
    let mut attrs = Vec::new();
    if let Some(assoc) = feedback_ctx
        .and_then(|f| f.get("associated_event_id"))
        .or_else(|| payload.get("event_id"))
        .and_then(Value::as_str)
    {
        attrs.push(kv_str("sentry.feedback.associated_event_id", assoc));
    }
    let record = OtlpLogRecord {
        time_unix_nano: sentry_timestamp_ns(payload.get("timestamp"), now_ns),
        observed_time_unix_nano: now_ns,
        severity_number: 9,
        severity_text: "Information".to_string(),
        body: Some(AnyValue::String(msg.to_string())),
        attributes: attrs,
        dropped_attributes_count: 0,
        flags: 0,
        trace_id: String::new(),
        span_id: String::new(),
        event_name: "sentry.feedback".to_string(),
    };
    push_sentry_logs(out, resource, vec![record]);
}

fn sentry_root_span_kind(op: &str) -> i32 {
    let lower = op.to_ascii_lowercase();
    if lower.starts_with("queue.process") || lower.starts_with("messaging.receive") {
        5
    } else {
        2
    }
}

fn sentry_child_span_kind(op: &str) -> i32 {
    let lower = op.to_ascii_lowercase();
    if lower.starts_with("http.client")
        || lower.starts_with("db")
        || lower.starts_with("cache")
        || lower.starts_with("rpc.client")
    {
        3
    } else if lower.starts_with("queue.publish") || lower.starts_with("messaging.publish") {
        4
    } else if lower.starts_with("queue.process") || lower.starts_with("messaging.receive") {
        5
    } else if lower.starts_with("http.server") {
        2
    } else {
        1
    }
}

fn sentry_typed_value(typed: Option<&Value>, key: &str) -> Option<String> {
    let entry = typed?.as_object()?.get(key)?;
    let val = entry.get("value").unwrap_or(entry);
    val.as_str()
        .map(ToString::to_string)
        .or_else(|| (!val.is_null()).then(|| val.to_string()))
}

fn sentry_typed_attrs(typed: Option<&Value>) -> Vec<KeyValue> {
    let Some(obj) = typed.and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut attrs = Vec::with_capacity(obj.len());
    for (k, entry) in obj {
        let val = entry.get("value").unwrap_or(entry);
        if let Some(s) = val.as_str() {
            attrs.push(kv_str(k, s));
        } else if let Some(b) = val.as_bool() {
            attrs.push(KeyValue {
                key: k.clone(),
                value: AnyValue::Bool(b),
            });
        } else if let Some(i) = val.as_i64() {
            attrs.push(KeyValue {
                key: k.clone(),
                value: AnyValue::Int(i),
            });
        } else if let Some(f) = val.as_f64() {
            attrs.push(kv_double(k, f));
        } else if !val.is_null() {
            attrs.push(kv_str(k, val.to_string()));
        }
    }
    attrs
}

fn sentry_typed_resource(typed: Option<&Value>, env_hdr: Option<&Value>) -> OtlpResource {
    let mut base = sentry_service_resource(&Value::Null, env_hdr);
    if !base.attributes.iter().any(|kv| kv.key == "service.name") {
        if let Some(svc) = sentry_typed_value(typed, "service.name")
            .or_else(|| sentry_typed_value(typed, "sentry.sdk.name"))
            .filter(|s| !s.trim().is_empty())
        {
            base.attributes.push(kv_str("service.name", svc));
        }
    }
    if let Some(rel) = sentry_typed_value(typed, "sentry.release").filter(|s| !s.trim().is_empty())
    {
        if !base.attributes.iter().any(|kv| kv.key == "service.version") {
            base.attributes.push(kv_str("service.version", rel));
        }
    }
    if let Some(env) =
        sentry_typed_value(typed, "sentry.environment").filter(|s| !s.trim().is_empty())
    {
        if !base
            .attributes
            .iter()
            .any(|kv| kv.key == "deployment.environment")
        {
            base.attributes.push(kv_str("deployment.environment", env));
        }
    }
    base
}

fn sentry_timestamp_ns_opt(value: Option<&Value>) -> Option<u64> {
    let ts = sentry_timestamp_ns(value, 0);
    (ts > 0).then_some(ts)
}

/// Translates Sentry envelope standalone `"span"` items (both single-span v1 and
/// batched `{"items": [...]}` v2 formats, matching Node `SentryEnvelope.translateSpanItem`).
pub fn translate_sentry_span_item(
    payload: &Value,
    env_hdr: Option<&Value>,
    _now: DateTime<Utc>,
    out: &mut DecodedSentryPayload,
) {
    if let Some(items) = payload.get("items").and_then(Value::as_array) {
        for item in items {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let (Some(span_id), Some(trace_id), Some(start_ns), Some(end_ns)) = (
                obj.get("span_id")
                    .and_then(Value::as_str)
                    .and_then(|s| normalize_hex_id(s, 16)),
                obj.get("trace_id")
                    .and_then(Value::as_str)
                    .and_then(|s| normalize_hex_id(s, 32)),
                sentry_timestamp_ns_opt(obj.get("start_timestamp")),
                sentry_timestamp_ns_opt(obj.get("end_timestamp").or_else(|| obj.get("timestamp"))),
            ) else {
                continue;
            };
            let parent_span_id = obj
                .get("parent_span_id")
                .and_then(Value::as_str)
                .and_then(|s| normalize_hex_id(s, 16))
                .filter(|p| p != &span_id)
                .unwrap_or_default();
            let typed = obj.get("attributes");
            let op = sentry_typed_value(typed, "sentry.op").unwrap_or_default();
            let name = obj
                .get("name")
                .or_else(|| obj.get("description"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(ToString::to_string)
                .or_else(|| (!op.is_empty()).then(|| op.clone()))
                .unwrap_or_else(|| "span".to_string());
            let kind = if obj.get("is_segment").and_then(Value::as_bool) == Some(true) {
                sentry_root_span_kind(&op)
            } else {
                sentry_child_span_kind(&op)
            };
            let status_code = obj
                .get("status")
                .and_then(Value::as_str)
                .map(sentry_span_status)
                .unwrap_or(0);
            push_sentry_spans(
                out,
                sentry_typed_resource(typed, env_hdr),
                vec![OtlpSpan {
                    trace_id,
                    span_id,
                    trace_state: String::new(),
                    parent_span_id,
                    flags: 0,
                    name,
                    kind,
                    start_time_unix_nano: start_ns,
                    end_time_unix_nano: end_ns.max(start_ns),
                    attributes: sentry_typed_attrs(typed),
                    dropped_attributes_count: 0,
                    events: Vec::new(),
                    links: Vec::new(),
                    status_code,
                    status_message: String::new(),
                }],
            );
        }
        return;
    }

    let (Some(span_id), Some(trace_id), Some(start_ns), Some(end_ns)) = (
        payload
            .get("span_id")
            .and_then(Value::as_str)
            .and_then(|s| normalize_hex_id(s, 16)),
        payload
            .get("trace_id")
            .and_then(Value::as_str)
            .and_then(|s| normalize_hex_id(s, 32)),
        sentry_timestamp_ns_opt(payload.get("start_timestamp")),
        sentry_timestamp_ns_opt(
            payload
                .get("end_timestamp")
                .or_else(|| payload.get("timestamp")),
        ),
    ) else {
        return;
    };
    let parent_span_id = payload
        .get("parent_span_id")
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 16))
        .filter(|p| p != &span_id)
        .unwrap_or_default();
    let op = payload.get("op").and_then(Value::as_str).unwrap_or("");
    let name = payload
        .get("description")
        .or_else(|| payload.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(ToString::to_string)
        .or_else(|| (!op.is_empty()).then(|| op.to_string()))
        .unwrap_or_else(|| "sentry.span".to_string());
    let status_code = payload
        .get("status")
        .and_then(Value::as_str)
        .map(sentry_span_status)
        .unwrap_or(0);
    let mut attrs = Vec::new();
    if !op.is_empty() {
        attrs.push(kv_str("sentry.op", op));
    }
    if let Some(data) = payload.get("data").and_then(Value::as_object) {
        attrs.extend(json_map_to_key_values(data));
    }
    push_sentry_spans(
        out,
        sentry_service_resource(payload, env_hdr),
        vec![OtlpSpan {
            trace_id,
            span_id,
            trace_state: String::new(),
            parent_span_id,
            flags: 0,
            name,
            kind: sentry_child_span_kind(op),
            start_time_unix_nano: start_ns,
            end_time_unix_nano: end_ns.max(start_ns),
            attributes: attrs,
            dropped_attributes_count: 0,
            events: Vec::new(),
            links: Vec::new(),
            status_code,
            status_message: String::new(),
        }],
    );
}

const DEFAULT_SENTRY_PROFILE_INTERVAL_NS: u64 = 10_000_000;

fn sentry_frame_type_for_platform(platform: &str) -> &'static str {
    match platform.trim().to_ascii_lowercase().as_str() {
        "python" => "python",
        "node" | "javascript" => "javascript",
        "go" => "go",
        "ruby" => "ruby",
        "php" => "php",
        "java" | "kotlin" => "jvm",
        "dotnet" | "csharp" => "dotnet",
        "cocoa" | "c" | "cpp" | "rust" | "native" => "native",
        _ => "",
    }
}

fn sentry_scalar_str(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn sentry_non_neg_usize(value: Option<&Value>) -> Option<usize> {
    match value {
        Some(Value::Number(n)) => n.as_u64().and_then(|u| usize::try_from(u).ok()),
        Some(Value::String(s)) => s.trim().parse::<usize>().ok(),
        _ => None,
    }
}

fn sentry_non_neg_u64(value: Option<&Value>) -> Option<u64> {
    match value {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn sentry_sample_interval_ns(samples: &[(String, usize, u64)]) -> u64 {
    let mut by_thread: HashMap<&str, Vec<u64>> = HashMap::new();
    for (thread, _, ts) in samples {
        by_thread.entry(thread.as_str()).or_default().push(*ts);
    }
    let mut gaps = Vec::new();
    for times in by_thread.values_mut() {
        times.sort_unstable();
        for pair in times.windows(2) {
            if pair[1] > pair[0] {
                gaps.push(pair[1] - pair[0]);
            }
        }
    }
    if gaps.is_empty() {
        return DEFAULT_SENTRY_PROFILE_INTERVAL_NS;
    }
    gaps.sort_unstable();
    let median = gaps[gaps.len() / 2];
    if (100_000..=1_000_000_000).contains(&median) {
        median
    } else {
        DEFAULT_SENTRY_PROFILE_INTERVAL_NS
    }
}

struct SentryProfileDictBuilder<'a> {
    dict: &'a mut ProfilesDictionary,
    string_indexes: HashMap<String, i32>,
    attr_indexes: HashMap<(String, String), i32>,
    fn_indexes: HashMap<(String, String), i32>,
    loc_of_frame: HashMap<usize, i32>,
    stack_of_sentry: HashMap<usize, i32>,
}

impl<'a> SentryProfileDictBuilder<'a> {
    fn new(dict: &'a mut ProfilesDictionary) -> Self {
        if dict.string_table.is_empty() {
            dict.string_table.push(String::new());
        }
        if dict.attribute_table.is_empty() {
            dict.attribute_table.push(ProfileKeyValueAndUnit::default());
        }
        if dict.link_table.is_empty() {
            dict.link_table.push(ProfileLink::default());
        }
        let string_indexes = dict
            .string_table
            .iter()
            .enumerate()
            .map(|(i, s)| (s.clone(), i as i32))
            .collect();
        Self {
            dict,
            string_indexes,
            attr_indexes: HashMap::new(),
            fn_indexes: HashMap::new(),
            loc_of_frame: HashMap::new(),
            stack_of_sentry: HashMap::new(),
        }
    }

    fn intern_str(&mut self, text: &str) -> i32 {
        if let Some(&idx) = self.string_indexes.get(text) {
            return idx;
        }
        let idx = self.dict.string_table.len() as i32;
        self.dict.string_table.push(text.to_string());
        self.string_indexes.insert(text.to_string(), idx);
        idx
    }

    fn intern_attr(&mut self, key: &str, value: &str) -> i32 {
        let pair = (key.to_string(), value.to_string());
        if let Some(&idx) = self.attr_indexes.get(&pair) {
            return idx;
        }
        let key_strindex = self.intern_str(key);
        let idx = self.dict.attribute_table.len() as i32;
        self.dict.attribute_table.push(ProfileKeyValueAndUnit {
            key_strindex,
            value: Some(AnyValue::String(value.to_string())),
            unit_strindex: 0,
        });
        self.attr_indexes.insert(pair, idx);
        idx
    }

    fn location_of(&mut self, frame_idx: usize, frames: &[Value], platform: &str) -> i32 {
        if let Some(&li) = self.loc_of_frame.get(&frame_idx) {
            return li;
        }
        let fobj = frames.get(frame_idx).and_then(Value::as_object);
        let fname = fobj
            .and_then(|f| {
                f.get("function")
                    .or_else(|| f.get("instruction_addr"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("<unknown>");
        let file = fobj
            .and_then(|f| {
                f.get("filename")
                    .or_else(|| f.get("abs_path"))
                    .or_else(|| f.get("module"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .unwrap_or("");
        let fn_key = (fname.to_string(), file.to_string());
        let fn_idx = if let Some(&idx) = self.fn_indexes.get(&fn_key) {
            idx
        } else {
            let name_strindex = self.intern_str(fname);
            let filename_strindex = self.intern_str(file);
            let idx = self.dict.function_table.len() as i32;
            self.dict.function_table.push(ProfileFunction {
                name_strindex,
                system_name_strindex: 0,
                filename_strindex,
                start_line: 0,
            });
            self.fn_indexes.insert(fn_key, idx);
            idx
        };
        let lineno = fobj
            .and_then(|f| sentry_non_neg_u64(f.get("lineno")))
            .unwrap_or(0) as i64;
        let frame_plat = fobj
            .and_then(|f| f.get("platform"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(platform);
        let frame_type = sentry_frame_type_for_platform(frame_plat);
        let mut loc_attrs = Vec::new();
        if !frame_type.is_empty() {
            loc_attrs.push(self.intern_attr("profile.frame.type", frame_type));
        }
        let li = self.dict.location_table.len() as i32;
        self.dict.location_table.push(ProfileLocation {
            mapping_index: 0,
            address: 0,
            lines: vec![ProfileLine {
                function_index: fn_idx,
                line: lineno,
                column: 0,
            }],
            attribute_indices: loc_attrs,
        });
        self.loc_of_frame.insert(frame_idx, li);
        li
    }

    fn stack_of(
        &mut self,
        sentry_stack_id: usize,
        stacks: &[Value],
        frames: &[Value],
        platform: &str,
    ) -> i32 {
        if let Some(&idx) = self.stack_of_sentry.get(&sentry_stack_id) {
            return idx;
        }
        let mut location_indices = Vec::new();
        if let Some(frame_indices) = stacks.get(sentry_stack_id).and_then(Value::as_array) {
            for fi_val in frame_indices {
                if let Some(fi) = sentry_non_neg_usize(Some(fi_val)) {
                    if fi < frames.len() {
                        location_indices.push(self.location_of(fi, frames, platform));
                    }
                }
            }
        }
        let idx = self.dict.stack_table.len() as i32;
        self.dict
            .stack_table
            .push(ProfileStack { location_indices });
        self.stack_of_sentry.insert(sentry_stack_id, idx);
        idx
    }
}

/// Translates a Sentry envelope `"profile"` (v1) or `"profile_chunk"` (v2) item into
/// an OTLP `OtlpProfile` entry on `out.profiles` (matching Node `SentryEnvelope.translateProfile`).
pub fn translate_sentry_profile_item(
    payload: &Value,
    is_chunk: bool,
    env_hdr: Option<&Value>,
    now: DateTime<Utc>,
    out: &mut DecodedSentryPayload,
) {
    let Some(profile_obj) = payload.get("profile").and_then(Value::as_object) else {
        return;
    };
    let (Some(samples_arr), Some(stacks_arr)) = (
        profile_obj.get("samples").and_then(Value::as_array),
        profile_obj.get("stacks").and_then(Value::as_array),
    ) else {
        return;
    };
    let frames_arr = profile_obj
        .get("frames")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let threads = profile_obj
        .get("thread_metadata")
        .and_then(Value::as_object);
    let platform = payload
        .get("platform")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let base_ns = sentry_timestamp_ns(payload.get("timestamp"), datetime_to_unix_nano(now));

    let mut read_samples: Vec<(String, usize, u64)> = Vec::new();
    for sample in samples_arr {
        let Some(sobj) = sample.as_object() else {
            continue;
        };
        let Some(stack_id) = sentry_non_neg_usize(sobj.get("stack_id")) else {
            continue;
        };
        if stack_id >= stacks_arr.len() {
            continue;
        }
        let ts = if is_chunk {
            sentry_timestamp_ns_opt(sobj.get("timestamp"))
        } else {
            sentry_non_neg_u64(sobj.get("elapsed_since_start_ns"))
                .map(|elapsed| base_ns.saturating_add(elapsed))
        };
        if let Some(ts) = ts {
            read_samples.push((sentry_scalar_str(sobj.get("thread_id")), stack_id, ts));
        }
    }
    if read_samples.is_empty() {
        return;
    }

    let interval = sentry_sample_interval_ns(&read_samples);
    let tx_obj = payload
        .get("transaction")
        .and_then(Value::as_object)
        .or_else(|| {
            payload
                .get("transactions")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(Value::as_object)
        });
    let tx_id = tx_obj
        .and_then(|t| t.get("id"))
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 32));
    let tx_trace_id = tx_obj
        .and_then(|t| t.get("trace_id"))
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 32));
    let root_tx = tx_id
        .as_ref()
        .and_then(|id| out.transaction_spans.get(id))
        .cloned();
    let link_trace_id = tx_trace_id
        .clone()
        .or_else(|| root_tx.as_ref().map(|(t, _)| t.clone()));
    let link_span_id = root_tx
        .filter(|(t, _)| tx_trace_id.as_ref().is_none_or(|tx_t| tx_t == t))
        .map(|(_, s)| s)
        .unwrap_or_default();
    let active_thread = tx_obj
        .map(|t| sentry_scalar_str(t.get("active_thread_id")))
        .unwrap_or_default();

    let mut groups: BTreeMap<(String, usize), (u64, u64)> = BTreeMap::new();
    let mut start_ns = read_samples[0].2;
    let mut end_ns = read_samples[0].2;
    for (thread, stack_id, ts) in &read_samples {
        start_ns = start_ns.min(*ts);
        end_ns = end_ns.max(*ts);
        groups
            .entry((thread.clone(), *stack_id))
            .and_modify(|(cnt, first)| {
                *cnt += 1;
                *first = (*first).min(*ts);
            })
            .or_insert((1, *ts));
    }

    let mut builder = SentryProfileDictBuilder::new(&mut out.profiles.dictionary);
    let link_index = if let Some(ref tid) = link_trace_id {
        let idx = builder.dict.link_table.len() as i32;
        builder.dict.link_table.push(ProfileLink {
            trace_id: tid.clone(),
            span_id: link_span_id,
        });
        idx
    } else {
        0
    };

    let mut otlp_samples = Vec::with_capacity(groups.len());
    for ((thread, sentry_stack_id), (count, first_ts)) in groups {
        let stack_index = builder.stack_of(sentry_stack_id, stacks_arr, frames_arr, &platform);
        let mut sample_attr_indices = Vec::new();
        if !thread.is_empty() {
            sample_attr_indices.push(builder.intern_attr("thread.id", &thread));
            if let Some(tname) = threads
                .and_then(|tm| tm.get(&thread))
                .and_then(|t| t.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                sample_attr_indices.push(builder.intern_attr("thread.name", tname));
            }
        }
        let sample_link_idx =
            if link_index > 0 && (active_thread.is_empty() || active_thread == thread) {
                link_index
            } else {
                0
            };
        otlp_samples.push(OtlpProfileSample {
            stack_index,
            attribute_indices: sample_attr_indices,
            link_index: sample_link_idx,
            values: vec![count as i64],
            timestamps_unix_nano: vec![first_ts],
        });
    }

    let mut prof_attr_indices = Vec::new();
    if let Some(tx_name) = tx_obj
        .and_then(|t| t.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        prof_attr_indices.push(builder.intern_attr("sentry.transaction.name", tx_name));
    }
    if let Some(ref tid) = tx_id {
        prof_attr_indices.push(builder.intern_attr("sentry.transaction.id", tid));
    }
    if let Some(prof_id_attr) = payload
        .get("profiler_id")
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 32))
    {
        prof_attr_indices.push(builder.intern_attr("sentry.profiler_id", &prof_id_attr));
    }
    if !platform.is_empty() {
        prof_attr_indices.push(builder.intern_attr("sentry.platform", &platform));
    }

    let samples_type_idx = builder.intern_str("samples");
    let count_unit_idx = builder.intern_str("count");
    let wall_type_idx = builder.intern_str("wall");
    let ns_unit_idx = builder.intern_str("nanoseconds");
    let profile_id = payload
        .get(if is_chunk { "chunk_id" } else { "event_id" })
        .and_then(Value::as_str)
        .and_then(|s| normalize_hex_id(s, 32))
        .unwrap_or_else(|| Uuid::new_v4().simple().to_string());
    let resource = sentry_service_resource(payload, env_hdr);

    out.profiles.resource_profiles.push(ResourceProfiles {
        resource: (!resource.attributes.is_empty()).then_some(resource),
        scope_profiles: vec![ScopeProfiles {
            scope: Some(InstrumentationScope {
                name: "oneuptime-sentry".to_string(),
                ..InstrumentationScope::default()
            }),
            profiles: vec![OtlpProfile {
                sample_type: Some(ProfileValueType {
                    type_strindex: samples_type_idx,
                    unit_strindex: count_unit_idx,
                }),
                samples: otlp_samples,
                time_unix_nano: start_ns,
                duration_nano: end_ns.saturating_add(interval).saturating_sub(start_ns),
                period_type: Some(ProfileValueType {
                    type_strindex: wall_type_idx,
                    unit_strindex: ns_unit_idx,
                }),
                period: interval as i64,
                profile_id,
                dropped_attributes_count: 0,
                original_payload_format: if is_chunk {
                    "sentry.profile_chunk".to_string()
                } else {
                    "sentry.profile".to_string()
                },
                attribute_indices: prof_attr_indices,
            }],
            schema_url: String::new(),
        }],
        schema_url: String::new(),
    });
}

fn push_sentry_spans(out: &mut DecodedSentryPayload, resource: OtlpResource, spans: Vec<OtlpSpan>) {
    if spans.is_empty() {
        return;
    }
    out.traces.resource_spans.push(ResourceSpans {
        resource: (!resource.attributes.is_empty()).then_some(resource),
        scope_spans: vec![ScopeSpans {
            scope: Some(InstrumentationScope {
                name: "oneuptime-sentry".to_string(),
                ..InstrumentationScope::default()
            }),
            spans,
            schema_url: String::new(),
        }],
        schema_url: String::new(),
    });
}

fn push_sentry_logs(
    out: &mut DecodedSentryPayload,
    resource: OtlpResource,
    records: Vec<OtlpLogRecord>,
) {
    if records.is_empty() {
        return;
    }
    out.logs.resource_logs.push(ResourceLogs {
        resource: (!resource.attributes.is_empty()).then_some(resource),
        scope_logs: vec![ScopeLogs {
            scope: Some(InstrumentationScope {
                name: "oneuptime-sentry".to_string(),
                ..InstrumentationScope::default()
            }),
            log_records: records,
            schema_url: String::new(),
        }],
        schema_url: String::new(),
    });
}

/// Converts a JSON map of string/primitive attributes into OTLP `KeyValue` attributes.
pub fn json_map_to_key_values(map: &Map<String, Value>) -> Vec<KeyValue> {
    let mut out = Vec::with_capacity(map.len());
    for (k, v) in map {
        match v {
            Value::String(s) => out.push(kv_str(k, s)),
            Value::Bool(b) => out.push(KeyValue {
                key: k.clone(),
                value: AnyValue::Bool(*b),
            }),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    out.push(KeyValue {
                        key: k.clone(),
                        value: AnyValue::Int(i),
                    });
                } else if let Some(f) = n.as_f64() {
                    out.push(kv_double(k, f));
                }
            }
            Value::Null => {}
            other => out.push(kv_str(k, other.to_string())),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sentry_translators_cover_errors_messages_transactions_logs_checkins_and_feedback() {
        let now = Utc::now();
        assert_eq!(normalize_hex_id("", 16), None);
        assert_eq!(normalize_hex_id("0000", 16), None);
        assert_eq!(normalize_hex_id("zzzz", 16), None);
        assert_eq!(normalize_hex_id("AB-cd", 8).as_deref(), Some("0000abcd"));

        let hdr = json!({ "release": "billing@2.1.0", "environment": "prod" });
        let mut out = DecodedSentryPayload::default();

        // 1. Exception event with RFC3339 timestamp, frames (with/without lineno/colno), tags, trace context
        translate_sentry_event_value(
            &json!({
                "event_id": "ev1",
                "platform": "node",
                "server_name": "api-1",
                "timestamp": "2026-01-02T03:04:05Z",
                "tags": { "service.name": "checkout", "retries": 3, "empty": null },
                "contexts": { "trace": { "trace_id": "11223344", "span_id": "aabb" } },
                "exception": {
                    "values": [
                        {
                            "type": "TypeError",
                            "value": "boom",
                            "stacktrace": {
                                "frames": [
                                    { "function": "f1", "filename": "a.js", "lineno": 10, "colno": 2 },
                                    { "function": "f2", "abs_path": "/b.js", "lineno": 20 },
                                    { "filename": "c.js" }
                                ]
                            }
                        },
                        { "type": "InnerError" }
                    ]
                }
            }),
            Some(&hdr),
            now,
            &mut out,
        );
        assert_eq!(out.traces.resource_spans.len(), 1);

        // 2. Message event with float string timestamp & formatted message object
        translate_sentry_event_value(
            &json!({
                "timestamp": "1700000000.5",
                "level": "warning",
                "message": { "formatted": "disk almost full" },
                "contexts": { "trace": { "trace_id": "55667788", "span_id": "ccdd" } }
            }),
            Some(&hdr),
            now,
            &mut out,
        );
        // Invalid timestamp strings fall back to now
        translate_sentry_event_value(
            &json!({ "timestamp": "-1", "message": "neg" }),
            None,
            now,
            &mut out,
        );
        translate_sentry_event_value(
            &json!({ "timestamp": "bad-ts", "message": "bad" }),
            None,
            now,
            &mut out,
        );
        assert_eq!(out.logs.resource_logs.len(), 3);

        // 3. Transaction event with child spans (ok, error, default op/desc, numeric/bool/null data)
        translate_sentry_event_value(
            &json!({
                "type": "transaction",
                "transaction": "GET /orders",
                "start_timestamp": 1_700_000_000.0,
                "timestamp": 1_700_000_001.0,
                "contexts": {
                    "trace": {
                        "trace_id": "aabbccdd",
                        "span_id": "1122",
                        "parent_span_id": "0011",
                        "op": "http.server",
                        "status": "ok"
                    }
                },
                "spans": [
                    "not-an-object",
                    {
                        "span_id": "3344",
                        "op": "db.query",
                        "description": "SELECT 1",
                        "status": "internal_error",
                        "data": { "rows": 5, "cached": true, "note": "fast", "skip": null }
                    },
                    { "op": "cache.get" },
                    {}
                ]
            }),
            Some(&hdr),
            now,
            &mut out,
        );
        assert_eq!(out.traces.resource_spans.len(), 2);
        assert_eq!(out.traces.resource_spans[1].scope_spans[0].spans.len(), 4);

        // 4. Sentry log items (nested attribute value object, plain string, number, severity_number & level fallback)
        translate_sentry_log_item(
            &json!({
                "items": [
                    "skip-non-obj",
                    {
                        "timestamp": 1_700_000_000.0,
                        "severity_number": 17,
                        "body": "db error",
                        "trace_id": "11223344",
                        "attributes": {
                            "k1": { "value": "v1" },
                            "k2": { "value": 42 },
                            "k3": "plain",
                            "k4": true
                        }
                    },
                    { "level": "warn", "body": "warn msg" }
                ]
            }),
            Some(&hdr),
            now,
            &mut out,
        );
        translate_sentry_log_item(&json!({}), None, now, &mut out);

        // 5. Cron check-in (ok + error) and feedback
        translate_sentry_check_in(
            &json!({ "monitor_slug": "nightly", "status": "timeout", "check_in_id": "ci1", "duration": 12.5 }),
            Some(&hdr),
            now,
            &mut out,
        );
        translate_sentry_check_in(
            &json!({ "monitor_slug": "nightly", "status": "ok" }),
            None,
            now,
            &mut out,
        );
        translate_sentry_feedback(
            &json!({ "contexts": { "feedback": { "message": "love it", "associated_event_id": "ev1" } } }),
            Some(&hdr),
            now,
            &mut out,
        );

        // 6. json_map_to_key_values covers string, bool, i64, f64, null, array
        let map = json!({
            "s": "str",
            "b": true,
            "i": 7,
            "f": 2.5,
            "n": null,
            "a": [1, 2]
        });
        let kvs = map
            .as_object()
            .map(json_map_to_key_values)
            .unwrap_or_default();
        assert_eq!(kvs.len(), 5);
    }
}
