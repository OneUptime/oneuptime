//! Vercel Log Drain parser and OTLP log translator matching Node `VercelLogDrain.ts`.

use crate::otlp_bridge::kv_str;
use ou_telemetry::otlp_codec::{
    AnyValue, InstrumentationScope, KeyValue, OtlpLogRecord, OtlpLogsRequest, OtlpResource,
    ResourceLogs, ScopeLogs,
};
use serde_json::{Map, Value};
use std::collections::HashMap;

const STRING_FIELDS: &[(&str, &str)] = &[
    ("id", "vercel.log.id"),
    ("source", "vercel.source"),
    ("host", "vercel.host"),
    ("requestId", "vercel.request.id"),
    ("path", "vercel.path"),
    ("entrypoint", "vercel.entrypoint"),
    ("type", "vercel.type"),
    ("buildId", "vercel.build.id"),
    ("edgeType", "vercel.edge_type"),
    ("executionRegion", "vercel.execution_region"),
    ("branch", "vercel.branch"),
    ("customEnvironment", "vercel.custom_environment"),
    ("destination", "vercel.destination"),
    ("ja3Digest", "vercel.ja3_digest"),
    ("ja4Digest", "vercel.ja4_digest"),
];

const PROXY_STRING_FIELDS: &[(&str, &str)] = &[
    ("method", "http.request.method"),
    ("host", "server.address"),
    ("path", "url.path"),
    ("referer", "http.request.header.referer"),
    ("clientIp", "client.address"),
    ("scheme", "url.scheme"),
    ("region", "vercel.proxy.region"),
    ("cacheId", "vercel.cache.id"),
    ("pathType", "vercel.path_type"),
    ("pathTypeVariant", "vercel.path_type_variant"),
    ("vercelId", "vercel.id"),
    ("vercelCache", "vercel.cache"),
    ("lambdaRegion", "vercel.lambda_region"),
    ("wafAction", "vercel.waf.action"),
    ("wafRuleId", "vercel.waf.rule_id"),
];

const HEX_TRACE_ID_LEN: usize = 32;
const HEX_SPAN_ID_LEN: usize = 16;

fn kv_int(key: &str, value: i64) -> KeyValue {
    KeyValue {
        key: key.to_string(),
        value: AnyValue::Int(value),
    }
}

fn read_trimmed_string(val: Option<&Value>) -> String {
    val.and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn read_integer(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    if let Some(i) = v.as_i64() {
        return Some(i);
    }
    if let Some(u) = v.as_u64() {
        return i64::try_from(u).ok();
    }
    if let Some(f) = v.as_f64() {
        if f.is_finite() && f.fract() == 0.0 && f >= (i64::MIN as f64) && f <= (i64::MAX as f64) {
            return Some(f as i64);
        }
    }
    None
}

fn read_hex_id(val: Option<&Value>, expected_len: usize) -> String {
    let Some(s) = val.and_then(Value::as_str) else {
        return String::new();
    };
    if s.len() != expected_len || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return String::new();
    }
    s.to_ascii_lowercase()
}

fn ms_to_unix_nano(val: Option<&Value>, fallback_ns: u64) -> u64 {
    let Some(v) = val else {
        return fallback_ns;
    };
    if let Some(ms) = v.as_i64() {
        if ms >= 0 {
            return (ms as u64).saturating_mul(1_000_000);
        }
        return fallback_ns;
    }
    if let Some(ms) = v.as_u64() {
        return ms.saturating_mul(1_000_000);
    }
    if let Some(ms) = v.as_f64() {
        if ms.is_finite() && ms >= 0.0 {
            let trunc = ms.trunc();
            if trunc <= (u64::MAX / 1_000_000) as f64 {
                return (trunc as u64).saturating_mul(1_000_000);
            }
        }
    }
    fallback_ns
}

fn map_severity(level_lower: &str) -> (i32, String) {
    match level_lower {
        "info" => (9, "INFO".to_string()),
        "warning" => (13, "WARN".to_string()),
        "error" => (17, "ERROR".to_string()),
        "fatal" => (21, "FATAL".to_string()),
        other => (0, other.to_ascii_uppercase()),
    }
}

fn synthesize_body(record: &Map<String, Value>, proxy: Option<&Map<String, Value>>) -> String {
    if let Some(msg) = record.get("message").and_then(Value::as_str) {
        if !msg.is_empty() {
            return msg.to_string();
        }
    }
    let method = proxy
        .map(|p| read_trimmed_string(p.get("method")))
        .unwrap_or_default();
    let path = proxy
        .map(|p| read_trimmed_string(p.get("path")))
        .unwrap_or_default();
    if !method.is_empty() || !path.is_empty() {
        let status = proxy
            .and_then(|p| read_integer(p.get("statusCode")))
            .or_else(|| read_integer(record.get("statusCode")));
        let mut parts = Vec::with_capacity(3);
        if !method.is_empty() {
            parts.push(method);
        }
        if !path.is_empty() {
            parts.push(path);
        }
        if let Some(code) = status {
            parts.push(code.to_string());
        }
        return parts.join(" ");
    }
    String::new()
}

/// Parses a Vercel log drain body (JSON array, single JSON object, or fault-tolerant NDJSON).
/// Non-object items and malformed NDJSON lines are silently skipped (matching `VercelLogDrain.parseBody`).
pub(super) fn parse_vercel_log_body(bytes: &[u8]) -> Vec<Map<String, Value>> {
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.starts_with('[') {
        return match serde_json::from_str::<Value>(trimmed) {
            Ok(Value::Array(arr)) => arr
                .into_iter()
                .filter_map(|v| match v {
                    Value::Object(obj) => Some(obj),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
    }

    let mut records = Vec::new();
    for line in trimmed.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(line) {
            records.push(obj);
        }
    }
    if records.is_empty() && trimmed.starts_with('{') {
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) {
            records.push(obj);
        }
    }
    records
}

fn vercel_record_to_log_record(record: &Map<String, Value>, observed_ns: u64) -> OtlpLogRecord {
    let level_lower = read_trimmed_string(record.get("level")).to_ascii_lowercase();
    let (severity_number, severity_text) = map_severity(&level_lower);
    let proxy = record.get("proxy").and_then(Value::as_object);

    let mut attributes = Vec::new();
    for &(field, attr) in STRING_FIELDS {
        let val = read_trimmed_string(record.get(field));
        if !val.is_empty() {
            attributes.push(kv_str(attr, &val));
        }
    }
    if let Some(status_code) = read_integer(record.get("statusCode")) {
        attributes.push(kv_int("http.response.status_code", status_code));
    }

    if let Some(proxy_map) = proxy {
        for &(field, attr) in PROXY_STRING_FIELDS {
            let val = read_trimmed_string(proxy_map.get(field));
            if !val.is_empty() {
                attributes.push(kv_str(attr, &val));
            }
        }
        let user_agent_text = match proxy_map.get("userAgent") {
            Some(Value::Array(arr)) => arr
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
            other => read_trimmed_string(other),
        };
        if !user_agent_text.is_empty() {
            attributes.push(kv_str("user_agent.original", &user_agent_text));
        }
        if let Some(proxy_status) = read_integer(proxy_map.get("statusCode")) {
            attributes.push(kv_int("vercel.proxy.status_code", proxy_status));
        }
        if let Some(resp_bytes) = read_integer(proxy_map.get("responseByteSize")) {
            attributes.push(kv_int("http.response.body.size", resp_bytes));
        }
    }

    let time_unix_nano = ms_to_unix_nano(record.get("timestamp"), observed_ns);
    let body = synthesize_body(record, proxy);
    let trace_id = read_hex_id(
        record.get("traceId").or_else(|| record.get("trace.id")),
        HEX_TRACE_ID_LEN,
    );
    let span_id = read_hex_id(
        record.get("spanId").or_else(|| record.get("span.id")),
        HEX_SPAN_ID_LEN,
    );

    OtlpLogRecord {
        time_unix_nano,
        observed_time_unix_nano: observed_ns,
        severity_number,
        severity_text,
        body: Some(AnyValue::String(body)),
        attributes,
        dropped_attributes_count: 0,
        flags: 0,
        trace_id,
        span_id,
        event_name: String::new(),
    }
}

/// Converts parsed Vercel log drain records into an [`OtlpLogsRequest`], grouping records
/// into resources by `(projectId, projectName, environment, deploymentId)`.
pub(super) fn vercel_log_drain_to_otlp(
    records: &[Map<String, Value>],
    observed_ns: u64,
) -> OtlpLogsRequest {
    type GroupKey = (String, String, String, String);
    let mut group_idx: HashMap<GroupKey, usize> = HashMap::new();
    let mut groups: Vec<(Vec<KeyValue>, Vec<OtlpLogRecord>)> = Vec::new();

    for record in records {
        let project_id = read_trimmed_string(record.get("projectId"));
        let project_name = read_trimmed_string(record.get("projectName"));
        let environment = read_trimmed_string(record.get("environment"));
        let deployment_id = read_trimmed_string(record.get("deploymentId"));
        let key = (
            project_id.clone(),
            project_name.clone(),
            environment.clone(),
            deployment_id.clone(),
        );
        let idx = if let Some(&i) = group_idx.get(&key) {
            i
        } else {
            let service_name = if !project_name.is_empty() {
                project_name.as_str()
            } else if !project_id.is_empty() {
                project_id.as_str()
            } else {
                "vercel"
            };
            let mut attrs = vec![
                kv_str("service.name", service_name),
                kv_str("cloud.provider", "vercel"),
            ];
            if !project_id.is_empty() {
                attrs.push(kv_str("vercel.project.id", &project_id));
            }
            if !project_name.is_empty() {
                attrs.push(kv_str("vercel.project.name", &project_name));
            }
            if !environment.is_empty() {
                attrs.push(kv_str("deployment.environment.name", &environment));
            }
            if !deployment_id.is_empty() {
                attrs.push(kv_str("vercel.deployment.id", &deployment_id));
            }
            let i = groups.len();
            groups.push((attrs, Vec::new()));
            group_idx.insert(key, i);
            i
        };
        groups[idx]
            .1
            .push(vercel_record_to_log_record(record, observed_ns));
    }

    let resource_logs = groups
        .into_iter()
        .map(|(attributes, log_records)| ResourceLogs {
            resource: Some(OtlpResource {
                attributes,
                dropped_attributes_count: 0,
            }),
            scope_logs: vec![ScopeLogs {
                scope: Some(InstrumentationScope {
                    name: "vercel-log-drain".to_string(),
                    ..InstrumentationScope::default()
                }),
                log_records,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        })
        .collect();

    OtlpLogsRequest { resource_logs }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn attr_map(kvs: &[KeyValue]) -> HashMap<&str, Value> {
        kvs.iter()
            .map(|kv| (kv.key.as_str(), kv.value.to_json_value()))
            .collect()
    }

    #[test]
    fn vercel_translator_maps_resources_otel_attrs_request_body_traces_and_partial_ndjson() {
        let raw = concat!(
            r#"{"id":"log-1","timestamp":1700000001000,"level":"warning","projectId":"prj_1","projectName":"web-app","environment":"production","deploymentId":"dpl_9","source":"edge","requestId":"req-1","statusCode":201,"traceId":"0123456789ABCDEF0123456789abcdef","spanId":"0123456789ABCDEF","proxy":{"method":"POST","path":"/checkout","host":"app.example.com","clientIp":"203.0.113.5","statusCode":201,"responseByteSize":4096,"userAgent":["Mozilla/5.0","Chrome/120"],"wafAction":"allow"}}"#,
            "\n",
            "not-valid-json-line\n",
            r#"{"timestamp":1700000002000,"level":"error","projectId":"prj_2","message":"boom","trace.id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","span.id":"bbbbbbbbbbbbbbbb"}"#,
            "\n"
        );
        let parsed = parse_vercel_log_body(raw.as_bytes());
        assert_eq!(parsed.len(), 2, "must skip non-JSON line in NDJSON");

        let otlp = vercel_log_drain_to_otlp(&parsed, 1_700_000_099_000_000_000);
        assert_eq!(otlp.resource_logs.len(), 2);

        // Resource 1: web-app
        let rl1 = &otlp.resource_logs[0];
        let res1 = attr_map(
            &rl1.resource
                .as_ref()
                .map(|r| r.attributes.as_slice())
                .unwrap_or(&[]),
        );
        assert_eq!(res1.get("service.name"), Some(&json!("web-app")));
        assert_eq!(res1.get("cloud.provider"), Some(&json!("vercel")));
        assert_eq!(res1.get("vercel.project.id"), Some(&json!("prj_1")));
        assert_eq!(res1.get("vercel.project.name"), Some(&json!("web-app")));
        assert_eq!(
            res1.get("deployment.environment.name"),
            Some(&json!("production"))
        );
        assert_eq!(res1.get("vercel.deployment.id"), Some(&json!("dpl_9")));

        let rec1 = &rl1.scope_logs[0].log_records[0];
        assert_eq!(rec1.time_unix_nano, 1_700_000_001_000_000_000);
        assert_eq!(rec1.severity_number, 13);
        assert_eq!(rec1.severity_text, "WARN");
        assert_eq!(
            rec1.body,
            Some(AnyValue::String("POST /checkout 201".to_string()))
        );
        assert_eq!(rec1.trace_id, "0123456789abcdef0123456789abcdef");
        assert_eq!(rec1.span_id, "0123456789abcdef");
        let a1 = attr_map(&rec1.attributes);
        assert_eq!(a1.get("vercel.log.id"), Some(&json!("log-1")));
        assert_eq!(a1.get("vercel.source"), Some(&json!("edge")));
        assert_eq!(a1.get("vercel.request.id"), Some(&json!("req-1")));
        assert_eq!(a1.get("http.response.status_code"), Some(&json!(201)));
        assert_eq!(a1.get("http.request.method"), Some(&json!("POST")));
        assert_eq!(a1.get("url.path"), Some(&json!("/checkout")));
        assert_eq!(a1.get("server.address"), Some(&json!("app.example.com")));
        assert_eq!(a1.get("client.address"), Some(&json!("203.0.113.5")));
        assert_eq!(a1.get("vercel.proxy.status_code"), Some(&json!(201)));
        assert_eq!(a1.get("http.response.body.size"), Some(&json!(4096)));
        assert_eq!(
            a1.get("user_agent.original"),
            Some(&json!("Mozilla/5.0 Chrome/120"))
        );
        assert_eq!(a1.get("vercel.waf.action"), Some(&json!("allow")));

        // Resource 2: fallback service.name to projectId, trace.id/span.id fallback
        let rl2 = &otlp.resource_logs[1];
        let res2 = attr_map(
            &rl2.resource
                .as_ref()
                .map(|r| r.attributes.as_slice())
                .unwrap_or(&[]),
        );
        assert_eq!(res2.get("service.name"), Some(&json!("prj_2")));
        let rec2 = &rl2.scope_logs[0].log_records[0];
        assert_eq!(rec2.body, Some(AnyValue::String("boom".to_string())));
        assert_eq!(rec2.trace_id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        assert_eq!(rec2.span_id, "bbbbbbbbbbbbbbbb");

        // Empty delivery and fallback service name "vercel"
        assert!(parse_vercel_log_body(b"   \n  ").is_empty());
        let bare = parse_vercel_log_body(br#"{"message":"hi"}"#);
        let otlp_bare = vercel_log_drain_to_otlp(&bare, 1);
        let res_bare = attr_map(
            &otlp_bare.resource_logs[0]
                .resource
                .as_ref()
                .map(|r| r.attributes.as_slice())
                .unwrap_or(&[]),
        );
        assert_eq!(res_bare.get("service.name"), Some(&json!("vercel")));
    }
}
