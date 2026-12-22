//! Sentry Full OTLP Translator (Errors, Transactions, Logs, Check-Ins, Feedback).

use crate::otlp_bridge::{datetime_to_unix_nano, kv_double, kv_str};
use chrono::{DateTime, Utc};
use ou_telemetry::otlp_codec::{
    canonical_severity_text_for_number, log_severity_number_from_text, AnyValue,
    InstrumentationScope, KeyValue, OtlpLogRecord, OtlpLogsRequest, OtlpResource, OtlpSpan,
    OtlpSpanEvent, OtlpTracesRequest, ResourceLogs, ResourceSpans, ScopeLogs, ScopeSpans,
};
use serde_json::{Map, Value};
use uuid::Uuid;

// ============================================================================
// 4. Sentry Full OTLP Translator (Errors, Transactions + Child Spans, Logs, Check-ins, Feedback)
// ============================================================================

/// Result of translating a Sentry envelope or `/store` event into OTLP traces and logs.
#[derive(Debug, Default)]
pub struct DecodedSentryPayload {
    /// Envelope/event ID returned in `{"id": "..."}` (if any).
    pub event_id: Option<String>,
    /// Translated OTLP traces (error spans with `"exception"` events, transactions + child spans, span items).
    pub traces: OtlpTracesRequest,
    /// Translated OTLP logs (message events, Sentry log items, cron check-ins, user feedback).
    pub logs: OtlpLogsRequest,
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
