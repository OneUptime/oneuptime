//! Span ingestion repairs matching Node's `OtelTracesIngestService.ts`:
//! - W3C `tracestate` browser session correlation (`SessionTraceState.ts`)
//! - OpenStack OSProfiler & `oslo.messaging` span normalization & secret-arg stripping
//! - eBPF OBI / Beyla receiving-side messaging kind repair, ClickHouse HTTP & BullMQ
//!   protocol semantics, `span.metrics.skip` stripping, and Node.js inspector filtering

use crate::otlp_codec::{compute_is_entry_span, SpanItemV3};
use std::collections::BTreeMap;

/// Vendor key used by OneUptime BrowserRecorder in W3C `tracestate`.
pub const SESSION_TRACE_STATE_KEY: &str = "oneuptime";
/// Maximum accepted W3C `tracestate` length for session parsing (512 bytes).
pub const MAX_TRACE_STATE_LENGTH: usize = 512;
/// Maximum accepted W3C `tracestate` member count (32).
pub const MAX_TRACE_STATE_MEMBERS: usize = 32;

/// OSProfiler OTLP driver instrumentation scope name.
pub const OSPROFILER_DRIVER_SCOPE_NAME: &str = "osprofiler.drivers.otlp";
/// OpenStack native oslo.messaging instrumentation scope name.
pub const OSLO_MESSAGING_SCOPE_NAME: &str = "oslo.messaging";
/// OpenStack native oslo_middleware.tracing instrumentation scope name.
pub const OSLO_MIDDLEWARE_SCOPE_NAME: &str = "oslo_middleware.tracing";

const OBI_DISTRO_MARKERS: &[&str] = &["opentelemetry-ebpf-instrumentation", "beyla", "obi"];

const EPHEMERAL_PORT_RANGE_START: u16 = 32_768;

const OSPROFILER_ATTRIBUTES_KEPT: &[&str] = &[
    "http.path",
    "http.query",
    "http.method",
    "http.scheme",
    "http.hostname",
    "http.port",
    "db.statement",
    "name",
    "error",
    "status_code",
];

/// Parsed OneUptime browser session correlation fields from W3C `tracestate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTraceState {
    /// 32-hex replay session identifier (`sid:...`).
    pub session_id: String,
    /// Optional 16-hex synthetic browser parent span ID (`p:...`) to blank on entry spans.
    pub synthetic_parent_span_id: Option<String>,
}

/// Result of parsing and stripping OneUptime's `tracestate` member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSessionTraceState {
    /// Extracted session state, or `None` when absent or malformed.
    pub session_trace_state: Option<SessionTraceState>,
    /// Remaining W3C `tracestate` with EVERY `oneuptime` member removed so no
    /// session ID survives outside `SpanItemV3.sessionId` after erasure.
    pub remaining_trace_state: String,
}

/// Formats a W3C `tracestate` member carrying a session ID and optional synthetic parent ID.
pub fn build_session_trace_state_member(
    session_id: &str,
    synthetic_parent_span_id: Option<&str>,
) -> String {
    match synthetic_parent_span_id.filter(|p| !p.is_empty()) {
        Some(parent) => format!("{SESSION_TRACE_STATE_KEY}=sid:{session_id};p:{parent}"),
        None => format!("{SESSION_TRACE_STATE_KEY}=sid:{session_id}"),
    }
}

fn is_hex_len(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_all_zero(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b == b'0')
}

/// Parses and strips `oneuptime=sid:<32-hex>[;p:<16-hex>]` from a span's W3C `tracestate`
/// (exact port of `packages/Common/Utils/Rum/SessionTraceState.ts`).
pub fn parse_session_trace_state(trace_state: &str) -> ParsedSessionTraceState {
    if !trace_state.contains(SESSION_TRACE_STATE_KEY) {
        return ParsedSessionTraceState {
            session_trace_state: None,
            remaining_trace_state: trace_state.to_string(),
        };
    }

    let members: Vec<&str> = trace_state.split(',').collect();
    let is_within_bounds =
        trace_state.len() <= MAX_TRACE_STATE_LENGTH && members.len() <= MAX_TRACE_STATE_MEMBERS;

    let mut session_trace_state: Option<SessionTraceState> = None;
    let mut saw_session_member = false;
    let mut remaining = Vec::new();

    for raw_member in members {
        let member = raw_member.trim();
        if member.is_empty() {
            continue;
        }
        let (key, val_opt) = match member.find('=') {
            Some(eq) => (member[..eq].trim(), Some(&member[eq + 1..])),
            None => (member, None),
        };
        if key != SESSION_TRACE_STATE_KEY {
            remaining.push(member);
            continue;
        }
        if is_within_bounds && !saw_session_member {
            if let Some(val) = val_opt {
                session_trace_state = read_session_member_value(val);
            }
        }
        saw_session_member = true;
    }

    ParsedSessionTraceState {
        session_trace_state,
        remaining_trace_state: remaining.join(","),
    }
}

fn read_session_member_value(value: &str) -> Option<SessionTraceState> {
    let mut session_id: Option<String> = None;
    let mut synthetic_parent_span_id: Option<String> = None;

    for raw_field in value.split(';') {
        let field = raw_field.trim();
        let Some(colon) = field.find(':') else {
            continue;
        };
        let name = &field[..colon];
        let field_value = field[colon + 1..].to_ascii_lowercase();
        if name == "sid" && session_id.is_none() {
            if !is_hex_len(&field_value, 32) {
                return None;
            }
            session_id = Some(field_value);
        } else if name == "p"
            && synthetic_parent_span_id.is_none()
            && is_hex_len(&field_value, 16)
            && !is_all_zero(&field_value)
        {
            synthetic_parent_span_id = Some(field_value);
        }
    }

    let sid = session_id?;
    if is_all_zero(&sid) {
        return None;
    }
    Some(SessionTraceState {
        session_id: sid,
        synthetic_parent_span_id,
    })
}

/// Returns `true` when `attributes` indicates an OpenTelemetry eBPF Instrumentation (OBI / Beyla) span.
pub fn is_obi_span(attributes: &BTreeMap<String, String>) -> bool {
    let distro = attributes
        .get("resource.telemetry.distro.name")
        .or_else(|| attributes.get("telemetry.distro.name"))
        .or_else(|| attributes.get("scope.name"))
        .map(|s| s.trim().to_ascii_lowercase());
    let Some(name) = distro else {
        return false;
    };
    OBI_DISTRO_MARKERS.iter().any(|m| name.contains(m))
}

fn parse_port(attributes: &BTreeMap<String, String>, key: &str) -> Option<u16> {
    attributes.get(key)?.trim().parse::<u16>().ok()
}

/// Repairs eBPF OBI v0.14 receiving-side messaging span kinds (`ObiReceivingSideMessagingSpan.ts`):
/// brokers handling produce/fetch/deliver or MQTT/NATS broker-to-subscriber deliveries are
/// normalized back to `SPAN_KIND_SERVER` instead of `PRODUCER`/`CONSUMER`.
pub fn normalize_obi_receiving_side_messaging_span_kind(
    kind: &str,
    attributes: &BTreeMap<String, String>,
) -> String {
    if !is_obi_span(attributes) {
        return kind.to_string();
    }
    let Some(system) = attributes
        .get("messaging.system")
        .map(|s| s.trim().to_ascii_lowercase())
    else {
        return kind.to_string();
    };
    if !matches!(system.as_str(), "kafka" | "mqtt" | "nats") {
        return kind.to_string();
    }
    if !matches!(
        kind,
        "SPAN_KIND_PRODUCER" | "SPAN_KIND_CONSUMER" | "SPAN_KIND_CLIENT" | "SPAN_KIND_INTERNAL"
    ) {
        return kind.to_string();
    }

    let op = attributes
        .get("messaging.operation.name")
        .or_else(|| attributes.get("messaging.operation"))
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let server_port = parse_port(attributes, "server.port");
    let peer_port = parse_port(attributes, "network.peer.port");
    let has_peer_service =
        attributes.contains_key("service.peer.name") || attributes.contains_key("peer.service");

    // NATS broker MSG sent client-side (server.port == peer_port or has peer service) on `process` -> SERVER
    if system == "nats" && op == "process" {
        if let (Some(sp), Some(pp)) = (server_port, peer_port) {
            if sp == pp {
                return "SPAN_KIND_SERVER".to_string();
            }
            // Client's split delivery: server_port is listening (< ephemeral) and peer_port is ephemeral -> keep CONSUMER
            if sp < EPHEMERAL_PORT_RANGE_START && pp >= EPHEMERAL_PORT_RANGE_START {
                return "SPAN_KIND_CONSUMER".to_string();
            }
            return "SPAN_KIND_SERVER".to_string();
        }
        if has_peer_service {
            return "SPAN_KIND_SERVER".to_string();
        }
    }

    // MQTT or NATS broker PUBLISH to subscriber at an ephemeral port -> SERVER
    if matches!(system.as_str(), "mqtt" | "nats")
        && kind == "SPAN_KIND_PRODUCER"
        && server_port.is_some_and(|sp| sp >= EPHEMERAL_PORT_RANGE_START)
        && (peer_port == server_port || (peer_port.is_none() && has_peer_service))
    {
        return "SPAN_KIND_SERVER".to_string();
    }

    // Equal ports => client-typed span; different ports => receiving-side server span
    if let (Some(sp), Some(pp)) = (server_port, peer_port) {
        if sp != pp {
            return "SPAN_KIND_SERVER".to_string();
        }
    }

    kind.to_string()
}

/// Returns `true` when an OBI span is OBI's own Node.js inspector probe (`/json/version` etc.)
/// which should be dropped before evaluation.
pub fn is_obi_node_inspector_span(row: &SpanItemV3) -> bool {
    if !is_obi_span(&row.attributes) {
        return false;
    }
    let port = parse_port(&row.attributes, "server.port")
        .or_else(|| parse_port(&row.attributes, "url.port"));
    if port != Some(9229) {
        return false;
    }
    let path = row
        .attributes
        .get("url.path")
        .or_else(|| row.attributes.get("http.target"))
        .map(String::as_str)
        .unwrap_or_default();
    path.starts_with("/json")
}

/// Applies OBI/Beyla protocol semantics (`ObiSpanSemantics.ts`):
/// - Removes OBI's `span.metrics.skip` attribute
/// - Rewrites bare ClickHouse HTTP `POST /` spans with `db.system = clickhouse` & SQL operation name
/// - Rewrites bare Redis/BullMQ `evalsha` spans with queue semantics
pub fn apply_obi_span_semantics(row: &mut SpanItemV3) -> bool {
    if !is_obi_span(&row.attributes) {
        return false;
    }
    let mut dirty = row.attributes.remove("span.metrics.skip").is_some();

    let name = row.name.clone().unwrap_or_default();
    let kind = row.kind.clone().unwrap_or_default();

    // ClickHouse over HTTP: OBI CLIENT `POST /` targeting port 8123/8443 or with query param
    if kind == "SPAN_KIND_CLIENT" && (name == "POST /" || name == "GET /") {
        let port = parse_port(&row.attributes, "server.port");
        let query = row
            .attributes
            .get("url.query")
            .or_else(|| row.attributes.get("http.target"))
            .cloned()
            .unwrap_or_default();
        if matches!(port, Some(8123 | 8443)) || query.contains("query=") {
            row.attributes
                .insert("db.system".to_string(), "clickhouse".to_string());
            let op = if name.starts_with("POST") {
                "INSERT"
            } else {
                "SELECT"
            };
            row.attributes
                .insert("db.operation.name".to_string(), op.to_string());
            row.name = Some(format!("clickhouse {op}"));
            dirty = true;
        }
    }

    // BullMQ Redis Lua script (`evalsha` / `EVALSHA`) -> messaging operation
    if kind == "SPAN_KIND_CLIENT" && name.eq_ignore_ascii_case("evalsha") {
        let db_sys = row
            .attributes
            .get("db.system")
            .or_else(|| row.attributes.get("db.system.name"))
            .map(|s| s.to_ascii_lowercase());
        if db_sys
            .as_deref()
            .is_some_and(|s| s == "redis" || s == "valkey")
        {
            if let Some(stmt) = row
                .attributes
                .get("db.statement")
                .or_else(|| row.attributes.get("db.query.text"))
                .cloned()
            {
                let lower = stmt.to_ascii_lowercase();
                if lower.contains("bull:") {
                    row.attributes
                        .insert("messaging.system".to_string(), "bullmq".to_string());
                    if lower.contains(":active")
                        || lower.contains(":completed")
                        || lower.contains(":failed")
                    {
                        row.kind = Some("SPAN_KIND_CONSUMER".to_string());
                        row.name = Some("bullmq settle".to_string());
                    } else {
                        row.name = Some("bullmq enqueue".to_string());
                    }
                    dirty = true;
                }
            }
        }
    }

    dirty
}

/// Repairs OpenStack OSProfiler and `oslo.messaging` / `oslo_middleware.tracing` spans
/// (`OpenStackTraces.ts`):
/// - Drops sensitive driver attributes (`args`, `kwargs`, `result`, `db.params`, and any
///   unlisted OSProfiler driver attribute)
/// - Normalizes span name (stripping trailing `-start` corruption, templating UUIDs to `{id}`)
/// - Sets appropriate `SPAN_KIND_SERVER` / `SPAN_KIND_CLIENT` / `SPAN_KIND_CONSUMER`
/// - Marks `status_code = 2` (Error) when `error` attribute is truthy or `status_code >= 500`
pub fn repair_openstack_span(row: &mut SpanItemV3) -> bool {
    let scope = row
        .attributes
        .get("scope.name")
        .cloned()
        .unwrap_or_default();
    let is_osprofiler =
        scope == OSPROFILER_DRIVER_SCOPE_NAME || row.attributes.contains_key("osprofiler.project");
    let is_oslo = scope == OSLO_MESSAGING_SCOPE_NAME || scope == OSLO_MIDDLEWARE_SCOPE_NAME;
    if !is_osprofiler && !is_oslo {
        return false;
    }

    if is_osprofiler {
        // Keep only resource.*, scope.*, oneuptime.*, and OSPROFILER_ATTRIBUTES_KEPT
        row.attributes.retain(|k, _| {
            k.starts_with("resource.")
                || k.starts_with("scope.")
                || k.starts_with("oneuptime.")
                || OSPROFILER_ATTRIBUTES_KEPT.contains(&k.as_str())
        });

        // Copy driver HTTP/DB attributes to standard OpenTelemetry semantic conventions
        if let Some(method) = row.attributes.get("http.method").cloned() {
            row.attributes
                .entry("http.request.method".to_string())
                .or_insert(method);
        }
        if let Some(path) = row.attributes.get("http.path").cloned() {
            let route = replace_uuids_with_id(&path);
            row.attributes.insert("http.route".to_string(), route);
        }
        if let Some(code_str) = row.attributes.get("status_code").cloned() {
            if let Ok(code) = code_str.trim().parse::<u16>() {
                row.attributes
                    .insert("http.response.status_code".to_string(), code.to_string());
                if code >= 500 {
                    row.status_code = Some(2);
                    if row.status_message.as_deref().unwrap_or_default().is_empty() {
                        row.status_message = Some(format!("HTTP {code}"));
                    }
                }
            }
        }
        if row
            .attributes
            .get("error")
            .is_some_and(|v| !v.trim().is_empty() && !v.eq_ignore_ascii_case("false") && v != "0")
        {
            row.status_code = Some(2);
            if row.status_message.as_deref().unwrap_or_default().is_empty() {
                row.status_message = row.attributes.get("error").cloned();
            }
        }

        // Normalize OSProfiler span name and kind
        let raw_name = row.name.clone().unwrap_or_default();
        if let Some(method) = row.attributes.get("http.method").cloned() {
            let route = row
                .attributes
                .get("http.route")
                .cloned()
                .unwrap_or_else(|| "/".to_string());
            row.name = Some(format!("{} {route}", method.to_ascii_uppercase()));
            row.kind = Some("SPAN_KIND_SERVER".to_string());
        } else if let Some(stmt) = row.attributes.get("db.statement").cloned() {
            let op = stmt
                .split_whitespace()
                .next()
                .unwrap_or("SQL")
                .to_ascii_uppercase();
            row.name = Some(format!("SQL {op}"));
            row.kind = Some("SPAN_KIND_CLIENT".to_string());
        } else if raw_name.starts_with("WSGI_") {
            let rest = raw_name.trim_start_matches("WSGI_");
            row.name = Some(replace_uuids_with_id(&rest.replace('_', " ")));
            row.kind = Some("SPAN_KIND_SERVER".to_string());
        } else if raw_name.ends_with("-start") {
            row.name = Some(raw_name.trim_end_matches("-start").to_string());
        }
    } else {
        // oslo.messaging / oslo_middleware.tracing: strip raw call payloads if present
        row.attributes.remove("args");
        row.attributes.remove("kwargs");
        row.attributes.remove("result");
        if scope == OSLO_MESSAGING_SCOPE_NAME {
            let kind = row.kind.as_deref().unwrap_or_default();
            if kind == "SPAN_KIND_INTERNAL" {
                let op = row
                    .attributes
                    .get("messaging.operation")
                    .or_else(|| row.attributes.get("messaging.operation.name"))
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                if op == "process" || op == "receive" {
                    row.kind = Some("SPAN_KIND_CONSUMER".to_string());
                } else if op == "publish" || op == "send" {
                    row.kind = Some("SPAN_KIND_PRODUCER".to_string());
                }
            }
        }
    }

    row.is_entry_span = compute_is_entry_span(row.is_root_span, row.kind.as_deref());
    true
}

fn replace_uuids_with_id(path: &str) -> String {
    path.split('/')
        .map(|seg| {
            let is_uuid = seg.len() == 36
                && seg.as_bytes()[8] == b'-'
                && seg.as_bytes()[13] == b'-'
                && seg.as_bytes()[18] == b'-'
                && seg.as_bytes()[23] == b'-'
                && seg
                    .bytes()
                    .enumerate()
                    .all(|(i, b)| matches!(i, 8 | 13 | 18 | 23) || b.is_ascii_hexdigit());
            let is_hex32 = seg.len() == 32 && seg.bytes().all(|b| b.is_ascii_hexdigit());
            if is_uuid || is_hex32 {
                "{id}"
            } else {
                seg
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Runs all span repairs (OpenStack OSProfiler/oslo.messaging + OBI receiving-side kind &
/// protocol semantics) on `row` BEFORE drop filters, scrub rules, and pipelines.
/// Returns `false` if the span should be dropped (e.g. OBI Node.js inspector probe).
pub fn apply_span_repairs(row: &mut SpanItemV3) -> bool {
    let mut dirty = false;
    let was_openstack = repair_openstack_span(row);
    if was_openstack {
        dirty = true;
    } else if let Some(kind) = row.kind.as_deref() {
        let normalized_kind =
            normalize_obi_receiving_side_messaging_span_kind(kind, &row.attributes);
        if normalized_kind != kind {
            row.kind = Some(normalized_kind);
            row.is_entry_span = compute_is_entry_span(row.is_root_span, row.kind.as_deref());
            dirty = true;
        }
    }

    if is_obi_node_inspector_span(row) {
        return false;
    }

    if apply_obi_span_semantics(row) {
        row.is_entry_span = compute_is_entry_span(row.is_root_span, row.kind.as_deref());
        dirty = true;
    }

    if dirty {
        row.attribute_keys = row.attributes.keys().cloned().collect();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::{
        span_to_row, AnyValue, InstrumentationScope, KeyValue, OtlpResource, OtlpSpan,
        RowMaterializeContext,
    };
    use chrono::Utc;

    fn sample_ctx() -> RowMaterializeContext {
        RowMaterializeContext {
            project_id: "proj-1".to_string(),
            primary_entity_id: "svc-1".to_string(),
            primary_entity_type: "OpenTelemetry".to_string(),
            entity_keys: Vec::new(),
            scalar_entity_keys: Default::default(),
            resource_stamps: BTreeMap::new(),
            retention_days: 15,
            now: Utc::now(),
        }
    }

    #[test]
    fn session_tracestate_extracts_session_blanks_browser_parent_and_strips_member() {
        let member = build_session_trace_state_member(
            "0123456789abcdef0123456789abcdef",
            Some("fedcba9876543210"),
        );
        let parsed = parse_session_trace_state(&format!("vendor=abc, {member}, other=1"));
        assert_eq!(
            parsed.session_trace_state,
            Some(SessionTraceState {
                session_id: "0123456789abcdef0123456789abcdef".to_string(),
                synthetic_parent_span_id: Some("fedcba9876543210".to_string()),
            })
        );
        assert_eq!(parsed.remaining_trace_state, "vendor=abc,other=1");

        // Oversized or malformed oneuptime members are STILL stripped so no id leaks.
        let malformed = parse_session_trace_state("oneuptime=sid:not-hex,vendor=ok");
        assert!(malformed.session_trace_state.is_none());
        assert_eq!(malformed.remaining_trace_state, "vendor=ok");
    }

    #[test]
    fn osprofiler_span_strips_sensitive_args_and_repairs_http_route() {
        let sp = OtlpSpan {
            trace_id: "0123456789abcdef0123456789abcdef".to_string(),
            span_id: "1111111111111111".to_string(),
            name: "WSGI_POST_/v2.1/servers/123e4567-e89b-12d3-a456-426614174000".to_string(),
            kind: 1,
            attributes: vec![
                KeyValue {
                    key: "http.method".to_string(),
                    value: AnyValue::String("post".to_string()),
                },
                KeyValue {
                    key: "http.path".to_string(),
                    value: AnyValue::String(
                        "/v2.1/servers/123e4567-e89b-12d3-a456-426614174000".to_string(),
                    ),
                },
                KeyValue {
                    key: "args".to_string(),
                    value: AnyValue::String("{'adminPass': 'supersecret'}".to_string()),
                },
                KeyValue {
                    key: "db.params".to_string(),
                    value: AnyValue::String("secret_param".to_string()),
                },
            ],
            ..OtlpSpan::default()
        };
        let scope = InstrumentationScope {
            name: OSPROFILER_DRIVER_SCOPE_NAME.to_string(),
            ..InstrumentationScope::default()
        };
        let mut row = span_to_row(&sp, None, Some(&scope), &sample_ctx());
        assert!(apply_span_repairs(&mut row));
        assert!(!row.attributes.contains_key("args"));
        assert!(!row.attributes.contains_key("db.params"));
        assert_eq!(row.name.as_deref(), Some("POST /v2.1/servers/{id}"));
        assert_eq!(row.kind.as_deref(), Some("SPAN_KIND_SERVER"));
    }

    #[test]
    fn obi_receiving_side_broker_and_clickhouse_spans_are_repaired() {
        let res = OtlpResource {
            attributes: vec![KeyValue {
                key: "telemetry.distro.name".to_string(),
                value: AnyValue::String("opentelemetry-ebpf-instrumentation".to_string()),
            }],
            dropped_attributes_count: 0,
        };
        let sp = OtlpSpan {
            trace_id: "0123456789abcdef0123456789abcdef".to_string(),
            span_id: "2222222222222222".to_string(),
            name: "POST /".to_string(),
            kind: 3, // CLIENT
            attributes: vec![
                KeyValue {
                    key: "server.port".to_string(),
                    value: AnyValue::Int(8123),
                },
                KeyValue {
                    key: "span.metrics.skip".to_string(),
                    value: AnyValue::Bool(true),
                },
            ],
            ..OtlpSpan::default()
        };
        let mut row = span_to_row(&sp, Some(&res), None, &sample_ctx());
        assert!(apply_span_repairs(&mut row));
        assert!(!row.attributes.contains_key("span.metrics.skip"));
        assert_eq!(row.name.as_deref(), Some("clickhouse INSERT"));
        assert_eq!(
            row.attributes.get("db.system").map(String::as_str),
            Some("clickhouse")
        );

        let mut broker_attrs = BTreeMap::new();
        broker_attrs.insert(
            "resource.telemetry.distro.name".to_string(),
            "opentelemetry-ebpf-instrumentation".to_string(),
        );
        broker_attrs.insert("messaging.system".to_string(), "mqtt".to_string());
        broker_attrs.insert("server.port".to_string(), "49152".to_string());
        broker_attrs.insert("network.peer.port".to_string(), "49152".to_string());
        assert_eq!(
            normalize_obi_receiving_side_messaging_span_kind("SPAN_KIND_PRODUCER", &broker_attrs),
            "SPAN_KIND_SERVER"
        );
    }

    #[test]
    fn obi_nats_bullmq_inspector_and_oslo_messaging_span_repairs_cover_all_branches() {
        let obi_res = OtlpResource {
            attributes: vec![KeyValue {
                key: "telemetry.distro.name".to_string(),
                value: AnyValue::String("opentelemetry-ebpf-instrumentation".to_string()),
            }],
            dropped_attributes_count: 0,
        };

        // 1. NATS process spans: equal ports -> SERVER; well-known server + ephemeral peer -> CONSUMER;
        //    ephemeral server + well-known peer -> SERVER; peer service fallback -> SERVER.
        let base_nats = || {
            let mut m = BTreeMap::new();
            m.insert(
                "resource.telemetry.distro.name".to_string(),
                "opentelemetry-ebpf-instrumentation".to_string(),
            );
            m.insert("messaging.system".to_string(), "nats".to_string());
            m.insert(
                "messaging.operation.name".to_string(),
                "process".to_string(),
            );
            m
        };
        let mut a = base_nats();
        a.insert("server.port".to_string(), "4222".to_string());
        a.insert("network.peer.port".to_string(), "4222".to_string());
        assert_eq!(
            normalize_obi_receiving_side_messaging_span_kind("SPAN_KIND_CONSUMER", &a),
            "SPAN_KIND_SERVER"
        );
        let mut b = base_nats();
        b.insert("server.port".to_string(), "4222".to_string());
        b.insert("network.peer.port".to_string(), "50000".to_string());
        assert_eq!(
            normalize_obi_receiving_side_messaging_span_kind("SPAN_KIND_CONSUMER", &b),
            "SPAN_KIND_CONSUMER"
        );
        let mut c = base_nats();
        c.insert("server.port".to_string(), "50000".to_string());
        c.insert("network.peer.port".to_string(), "4222".to_string());
        assert_eq!(
            normalize_obi_receiving_side_messaging_span_kind("SPAN_KIND_CONSUMER", &c),
            "SPAN_KIND_SERVER"
        );
        let mut d = base_nats();
        d.insert("service.peer.name".to_string(), "nats-broker".to_string());
        assert_eq!(
            normalize_obi_receiving_side_messaging_span_kind("SPAN_KIND_CONSUMER", &d),
            "SPAN_KIND_SERVER"
        );
        // Non-NATS Kafka different ports -> SERVER; equal ports -> unchanged; unsupported system -> unchanged.
        let mut k = BTreeMap::new();
        k.insert(
            "resource.telemetry.distro.name".to_string(),
            "opentelemetry-ebpf-instrumentation".to_string(),
        );
        k.insert("messaging.system".to_string(), "kafka".to_string());
        k.insert("server.port".to_string(), "9092".to_string());
        k.insert("network.peer.port".to_string(), "51000".to_string());
        assert_eq!(
            normalize_obi_receiving_side_messaging_span_kind("SPAN_KIND_CLIENT", &k),
            "SPAN_KIND_SERVER"
        );
        k.insert("network.peer.port".to_string(), "9092".to_string());
        assert_eq!(
            normalize_obi_receiving_side_messaging_span_kind("SPAN_KIND_CLIENT", &k),
            "SPAN_KIND_CLIENT"
        );
        k.insert("messaging.system".to_string(), "rabbitmq".to_string());
        assert_eq!(
            normalize_obi_receiving_side_messaging_span_kind("SPAN_KIND_CLIENT", &k),
            "SPAN_KIND_CLIENT"
        );

        // 2. OBI Node.js inspector probe span is dropped (`apply_span_repairs` returns false).
        let inspector = OtlpSpan {
            trace_id: "0123456789abcdef0123456789abcdef".to_string(),
            span_id: "3333333333333333".to_string(),
            name: "GET /json/version".to_string(),
            kind: 3,
            attributes: vec![
                KeyValue {
                    key: "server.port".to_string(),
                    value: AnyValue::Int(9229),
                },
                KeyValue {
                    key: "url.path".to_string(),
                    value: AnyValue::String("/json/version".to_string()),
                },
            ],
            ..OtlpSpan::default()
        };
        let mut insp_row = span_to_row(&inspector, Some(&obi_res), None, &sample_ctx());
        assert!(!apply_span_repairs(&mut insp_row));

        // 3. OBI ClickHouse GET / with query= and BullMQ Redis evalsha (settle & enqueue).
        let ch_get = OtlpSpan {
            trace_id: "0123456789abcdef0123456789abcdef".to_string(),
            span_id: "4444444444444444".to_string(),
            name: "GET /".to_string(),
            kind: 3,
            attributes: vec![KeyValue {
                key: "url.query".to_string(),
                value: AnyValue::String("query=SELECT+1".to_string()),
            }],
            ..OtlpSpan::default()
        };
        let mut ch_row = span_to_row(&ch_get, Some(&obi_res), None, &sample_ctx());
        assert!(apply_span_repairs(&mut ch_row));
        assert_eq!(ch_row.name.as_deref(), Some("clickhouse SELECT"));

        for (stmt, expected_name, expected_kind) in [
            (
                "EVALSHA bull:jobs:completed",
                "bullmq settle",
                "SPAN_KIND_CONSUMER",
            ),
            (
                "EVALSHA bull:jobs:wait",
                "bullmq enqueue",
                "SPAN_KIND_CLIENT",
            ),
        ] {
            let bull = OtlpSpan {
                trace_id: "0123456789abcdef0123456789abcdef".to_string(),
                span_id: "5555555555555555".to_string(),
                name: "EVALSHA".to_string(),
                kind: 3,
                attributes: vec![
                    KeyValue {
                        key: "db.system".to_string(),
                        value: AnyValue::String("redis".to_string()),
                    },
                    KeyValue {
                        key: "db.statement".to_string(),
                        value: AnyValue::String(stmt.to_string()),
                    },
                ],
                ..OtlpSpan::default()
            };
            let mut bull_row = span_to_row(&bull, Some(&obi_res), None, &sample_ctx());
            assert!(apply_span_repairs(&mut bull_row));
            assert_eq!(bull_row.name.as_deref(), Some(expected_name));
            assert_eq!(bull_row.kind.as_deref(), Some(expected_kind));
        }

        // 4. OpenStack OSProfiler DB, WSGI, `-start`, HTTP 500, error attr, and oslo.messaging.
        let osprof_scope = InstrumentationScope {
            name: OSPROFILER_DRIVER_SCOPE_NAME.to_string(),
            ..InstrumentationScope::default()
        };
        let db_sp = OtlpSpan {
            trace_id: "0123456789abcdef0123456789abcdef".to_string(),
            span_id: "6666666666666666".to_string(),
            name: "db-start".to_string(),
            kind: 1,
            attributes: vec![
                KeyValue {
                    key: "db.statement".to_string(),
                    value: AnyValue::String("select * from instances".to_string()),
                },
                KeyValue {
                    key: "status_code".to_string(),
                    value: AnyValue::String("503".to_string()),
                },
            ],
            ..OtlpSpan::default()
        };
        let mut db_row = span_to_row(&db_sp, None, Some(&osprof_scope), &sample_ctx());
        assert!(apply_span_repairs(&mut db_row));
        assert_eq!(db_row.name.as_deref(), Some("SQL SELECT"));
        assert_eq!(db_row.status_code, Some(2));
        assert_eq!(db_row.status_message.as_deref(), Some("HTTP 503"));

        let wsgi_sp = OtlpSpan {
            trace_id: "0123456789abcdef0123456789abcdef".to_string(),
            span_id: "7777777777777777".to_string(),
            name: "WSGI_GET_/v2/0123456789abcdef0123456789abcdef".to_string(),
            kind: 1,
            attributes: vec![KeyValue {
                key: "error".to_string(),
                value: AnyValue::String("boom".to_string()),
            }],
            ..OtlpSpan::default()
        };
        let mut wsgi_row = span_to_row(&wsgi_sp, None, Some(&osprof_scope), &sample_ctx());
        assert!(apply_span_repairs(&mut wsgi_row));
        assert_eq!(wsgi_row.name.as_deref(), Some("GET /v2/{id}"));
        assert_eq!(wsgi_row.status_code, Some(2));

        let start_sp = OtlpSpan {
            trace_id: "0123456789abcdef0123456789abcdef".to_string(),
            span_id: "8888888888888888".to_string(),
            name: "rpc_call-start".to_string(),
            kind: 1,
            ..OtlpSpan::default()
        };
        let mut start_row = span_to_row(&start_sp, None, Some(&osprof_scope), &sample_ctx());
        assert!(apply_span_repairs(&mut start_row));
        assert_eq!(start_row.name.as_deref(), Some("rpc_call"));

        let oslo_scope = InstrumentationScope {
            name: OSLO_MESSAGING_SCOPE_NAME.to_string(),
            ..InstrumentationScope::default()
        };
        for (op, expected_kind) in [
            ("process", "SPAN_KIND_CONSUMER"),
            ("publish", "SPAN_KIND_PRODUCER"),
        ] {
            let oslo_sp = OtlpSpan {
                trace_id: "0123456789abcdef0123456789abcdef".to_string(),
                span_id: "9999999999999999".to_string(),
                name: "cast".to_string(),
                kind: 1,
                attributes: vec![
                    KeyValue {
                        key: "messaging.operation".to_string(),
                        value: AnyValue::String(op.to_string()),
                    },
                    KeyValue {
                        key: "args".to_string(),
                        value: AnyValue::String("secret".to_string()),
                    },
                    KeyValue {
                        key: "kwargs".to_string(),
                        value: AnyValue::String("secret".to_string()),
                    },
                    KeyValue {
                        key: "result".to_string(),
                        value: AnyValue::String("secret".to_string()),
                    },
                ],
                ..OtlpSpan::default()
            };
            let mut oslo_row = span_to_row(&oslo_sp, None, Some(&oslo_scope), &sample_ctx());
            assert!(apply_span_repairs(&mut oslo_row));
            assert_eq!(oslo_row.kind.as_deref(), Some(expected_kind));
            assert!(!oslo_row.attributes.contains_key("args"));
        }
    }
}
