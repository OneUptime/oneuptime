//! Phase 3.3 (#13717): Secondary Telemetry Protocols, Syslog UDP/TCP Listener,
//! Pure-Rust MQTT v3.1.1 Broker (TCP + WebSocket), Cloud Streams (AWS Firehose,
//! GCP Pub/Sub, Azure Event Hubs, Vercel Log Drain), Pyroscope, Specialized
//! Feeds, and Internal Telemetry-Writer Endpoints.

use crate::auth::{
    authenticate_http, bearer_as_sent, check_project_signal_shed_429,
    ingestion_disabled_ok_response, read_oneuptime_token, read_token_or, stamp_key_use,
    thrown_refusal, CloudStreamLookup, CloudStreamRefusalReason, CloudStreamSighting, IngestSignal,
    IngestionKeyError, KeyType, OidcVerifyError, TelemetryIngestSurface, TelemetryKeyStore,
    TelemetryState,
};
use crate::compatible::{compatible_key, decode_base64_like_node, KeyScheme};
use crate::dsym::{
    self, DsymStoreBackend, DsymUpload, UploadedDsymPart, MAX_DSYM_FILES_PER_REQUEST,
};
use crate::secondary_stores::{AnalyticsAppResolution, DedupClaimOutcome, DedupNamespace};
use crate::wire::{
    capture_request_id, decode_body_http, decode_http_body, extract_bearer_token, gunzip_bounded,
    header_str, is_gzip_magic, json_error, json_refusal, map_wire_codec_error,
    parse_multipart_form, verify_hmac_sha1_hex, verify_hmac_sha256_hex, write_ch_rows,
    write_rows_http, ProtoReader, ProtoWriter, WireCodecError, UNEXPLAINED_SERVER_ERROR_MESSAGE,
};
use axum::body::Bytes;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Datelike, NaiveDateTime, TimeZone, Utc};
use ou_db_ch::IngestBuffer;
use ou_telemetry::auth::RpmDecision;
use ou_telemetry::ingestion_keys::{is_uuid, secret_digest, secret_digests_match};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UdpSocket};

/// Standard large ingest body limit (50 MiB).
pub const LARGE_BODY_LIMIT: usize = 50 * 1024 * 1024;
/// AWS Firehose wire payload ceiling (4 MiB).
pub const FIREHOSE_MAX_WIRE_BYTES: usize = 4 * 1024 * 1024;
/// AWS Firehose total decoded ceiling (32 MiB).
pub const FIREHOSE_MAX_DECODED_BYTES: usize = 32 * 1024 * 1024;
/// AWS Firehose per-record decoded ceiling (8 MiB).
pub const FIREHOSE_MAX_RECORD_BYTES: usize = 8 * 1024 * 1024;
/// GCP Pub/Sub wire payload ceiling (1 MiB).
pub const PUBSUB_MAX_WIRE_BYTES: usize = 1024 * 1024;
/// GCP Pub/Sub decoded message data ceiling (512 KiB).
pub const PUBSUB_MAX_DATA_BYTES: usize = 512 * 1024;
/// OpAMP protobuf message cap (1 MiB).
pub const OPAMP_MAX_BYTES: usize = 1024 * 1024;
/// Product analytics batch wire cap (64 KiB, `PRODUCT_ANALYTICS_MAX_BATCH_BYTES`).
pub const PRODUCT_ANALYTICS_MAX_BATCH_BYTES: usize = 64 * 1024;
/// Maximum Kubernetes cost allocation rows per request (`MAX_KUBERNETES_COST_ALLOCATIONS_PER_REQUEST`).
pub const MAX_K8S_COST_ALLOCATIONS: usize = 5_000;
/// Maximum single MQTT packet size (256 KiB payload + 8 KiB header headroom).
pub const MQTT_MAX_PACKET_BYTES: usize = 256 * 1024 + 8 * 1024;
/// Default MQTT maximum concurrent connections (`MQTT_MAX_CONNECTIONS`).
pub const DEFAULT_MQTT_MAX_CONNECTIONS: usize = 10_000;

/// Builds the Axum router mounting all secondary telemetry protocols under
/// `["/telemetry", "/"]` and internal telemetry-writer endpoints at root.
/// The telemetry queue's backlog is served under `/telemetry` alone: Node
/// mounts the App's own `/metrics/queue-size` (`AppMetricsAPI`, every queue
/// the process takes jobs from) at the root before any feature set, so
/// telemetry's never answers there, and the worker runtime's metrics router
/// (`ou_workers::build_metrics_router`) serves that path beside this one.
pub fn router(state: TelemetryState) -> Router {
    let mqtt_broker = Arc::new(MqttBroker::new(
        state.key_store.clone(),
        state.ingest_buffer.clone(),
        DEFAULT_MQTT_MAX_CONNECTIONS,
    ));
    router_with_mqtt(state, mqtt_broker)
}

async fn authorize_cluster_key_middleware(
    State(key_store): State<Arc<dyn TelemetryKeyStore>>,
    req: Request,
    next: Next,
) -> Response {
    key_store
        .cluster_key_authorization()
        .authorize_request(req, next)
        .await
}

/// Builds the secondary telemetry router with an explicitly configured `MqttBroker`.
pub fn router_with_mqtt(state: TelemetryState, mqtt_broker: Arc<MqttBroker>) -> Router {
    let key_store = state.key_store.clone();
    let prefixed = Router::new()
        .route("/fluentd/v1/logs", post(fluent_ingest))
        .route("/syslog/v1/logs", post(syslog_http_ingest))
        .route("/aws-firehose/v1/metrics", post(firehose_metrics_ingest))
        .route("/aws-firehose/v1/logs", post(firehose_logs_ingest))
        .route("/gcp-pubsub/v1/logs", post(gcp_pubsub_ingest))
        .route("/vercel/v1/logs", post(vercel_log_drain_ingest))
        .route("/pyroscope/ingest", post(pyroscope_ingest))
        .route(
            "/pyroscope/push.v1.PusherService/Push",
            post(pyroscope_push_ingest),
        )
        .route("/change-events/v1/ingest", post(change_events_ingest))
        .route("/security-events/v1/ingest", post(security_events_ingest))
        .route("/openlineage/api/v1/lineage", post(openlineage_ingest))
        .route("/dbt/v1/artifacts", post(dbt_artifacts_ingest))
        .route("/kubernetes-cost/ingest", post(kubernetes_cost_ingest))
        .route(
            "/session-replay/v1/events",
            post(product_analytics_events_ingest),
        )
        .route(
            "/fivetran/v1/webhook/{ingestionKeyId}",
            post(fivetran_webhook_ingest),
        )
        .route(
            "/airbyte/v1/webhook/{ingestionKey}",
            post(airbyte_webhook_ingest),
        )
        .route("/opamp/v1", post(opamp_ingest))
        .route("/dsyms/v1/upload", post(dsyms_upload))
        .route(
            "/android-agent/v1/log-sessions",
            post(android_agent_log_sessions),
        )
        .with_state(state.clone());
    let telemetry_only = Router::new()
        .route("/metrics/queue-size", get(metrics_queue_size))
        .with_state(state.clone());

    let writer_insert = Router::new()
        .route("/telemetry-writer/insert", post(telemetry_writer_insert))
        .layer(axum::middleware::from_fn_with_state(
            key_store.clone(),
            authorize_cluster_key_middleware,
        ))
        .with_state(state.clone());

    let internal_metrics = Router::new()
        .route(
            "/metrics/telemetry-writer-shed-rate",
            get(telemetry_writer_shed_rate),
        )
        .with_state(state);

    let ws_mqtt = Router::new()
        .route("/mqtt", get(mqtt_ws_upgrade))
        .with_state(mqtt_broker);

    Router::new()
        .nest("/telemetry", prefixed.clone().merge(telemetry_only))
        .merge(prefixed)
        .merge(writer_insert)
        .merge(internal_metrics)
        .merge(ws_mqtt)
        .layer(axum::middleware::from_fn_with_state(
            key_store,
            stamp_key_use,
        ))
        .layer(axum::middleware::from_fn(capture_request_id))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
}

// ============================================================================
// 1. Fluent (`POST /fluentd/v1/logs`)
// ============================================================================

async fn fluent_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = read_oneuptime_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Fluent,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy.project_id, IngestSignal::Logs)?;

    let content_type = header_str(&headers, "content-type")
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.contains("msgpack") {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "MessagePack format is not supported on /fluentd/v1/logs. Send JSON, NDJSON, or plain text.",
        ));
    }

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let text = std::str::from_utf8(&decoded)
        .map_err(|_| json_refusal(StatusCode::BAD_REQUEST, "Fluent body must be valid UTF-8."))?;
    let records = parse_fluent_records(&content_type, text)
        .map_err(|msg| json_refusal(StatusCode::BAD_REQUEST, msg))?;

    let now = Utc::now().to_rfc3339();
    let rows: Vec<Value> = records
        .into_iter()
        .map(|rec| fluent_record_to_log_row(&policy.project_id, rec, &now))
        .collect();

    write_rows_http(state.ingest_buffer.as_ref(), "LogItemV3", &rows).await?;

    Ok((StatusCode::OK, Json(json!({ "ingested": rows.len() }))).into_response())
}

fn parse_fluent_records(content_type: &str, text: &str) -> Result<Vec<Value>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    if content_type.starts_with("text/") {
        return Ok(trimmed
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| json!({ "message": l }))
            .collect());
    }

    if content_type.contains("ndjson") || content_type.contains("json-lines") {
        let mut out = Vec::new();
        for line in trimmed.lines().map(str::trim).filter(|l| !l.is_empty()) {
            match serde_json::from_str::<Value>(line) {
                Ok(v) => out.push(v),
                Err(_) => out.push(json!({ "message": line })),
            }
        }
        return Ok(out);
    }

    // Try single JSON document (object or array)
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        return match val {
            Value::Array(arr) => Ok(arr),
            Value::Object(_) => Ok(vec![val]),
            other => Ok(vec![json!({ "message": other.to_string() })]),
        };
    }

    // Try concatenated JSON stream (Fluent Bit `json_stream` or line-delimited JSON)
    let stream = serde_json::Deserializer::from_str(trimmed).into_iter::<Value>();
    let mut records = Vec::new();
    for item in stream {
        match item {
            Ok(v) => records.push(v),
            Err(_) => {
                return Err(
                    "Invalid JSON body on /fluentd/v1/logs (expected JSON object, array, stream, or NDJSON)."
                        .to_string(),
                );
            }
        }
    }
    Ok(records)
}

fn fluent_record_to_log_row(project_id: &str, record: Value, now_iso: &str) -> Value {
    match record {
        Value::Object(mut obj) => {
            let body = obj
                .remove("message")
                .or_else(|| obj.remove("log"))
                .or_else(|| obj.remove("msg"))
                .map(|v| json_value_to_string(&v))
                .unwrap_or_else(|| Value::Object(obj.clone()).to_string());
            let severity_text = obj
                .get("level")
                .or_else(|| obj.get("severity"))
                .and_then(Value::as_str)
                .unwrap_or("INFO")
                .to_ascii_uppercase();
            let time = obj
                .get("time")
                .or_else(|| obj.get("timestamp"))
                .or_else(|| obj.get("@timestamp"))
                .map(json_value_to_string)
                .unwrap_or_else(|| now_iso.to_string());
            json!({
                "projectId": project_id,
                "time": time,
                "observedTime": now_iso,
                "severityText": severity_text,
                "severityNumber": severity_number_from_text(&severity_text),
                "body": body,
                "attributes": flatten_string_map(&obj),
                "source": "fluent",
            })
        }
        other => json!({
            "projectId": project_id,
            "time": now_iso,
            "observedTime": now_iso,
            "severityText": "INFO",
            "severityNumber": 9,
            "body": json_value_to_string(&other),
            "attributes": {},
            "source": "fluent",
        }),
    }
}

// ============================================================================
// 2. Syslog (`POST /syslog/v1/logs` + UDP/TCP RFC 3164 & RFC 5424 Listener)
// ============================================================================

/// Parsed representation of an RFC 5424 or RFC 3164 syslog line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedSyslogMessage {
    /// Original trimmed line.
    pub raw: String,
    /// Message text (after header / structured data / BOM stripped).
    pub message: String,
    /// Raw PRI value (`0..=191`).
    pub priority: Option<u16>,
    /// Syslog facility (`priority / 8`).
    pub facility: Option<u16>,
    /// Syslog severity (`priority % 8`, 0 = emerg .. 7 = debug).
    pub severity: Option<u16>,
    /// RFC 5424 version (present for RFC 5424 messages).
    pub version: Option<u16>,
    /// Parsed RFC 5424 or RFC 3164 timestamp.
    pub timestamp: Option<DateTime<Utc>>,
    /// Hostname field.
    pub hostname: Option<String>,
    /// Application / tag name.
    pub app_name: Option<String>,
    /// Process ID.
    pub proc_id: Option<String>,
    /// RFC 5424 MSGID.
    pub msg_id: Option<String>,
    /// Parsed RFC 5424 structured data (`sd_id -> { param -> value }`).
    pub structured_data: HashMap<String, HashMap<String, String>>,
}

/// Parses an RFC 5424, RFC 3164, or fallback raw syslog message.
pub fn parse_syslog_message(raw: &str) -> Option<ParsedSyslogMessage> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let (priority, facility, severity, rest) = parse_syslog_pri(trimmed);

    if let Some(parsed) = parse_rfc5424(trimmed, rest, priority, facility, severity) {
        return Some(parsed);
    }

    if let Some(parsed) = parse_rfc3164(trimmed, rest, priority, facility, severity) {
        return Some(parsed);
    }

    Some(ParsedSyslogMessage {
        raw: trimmed.to_string(),
        message: strip_bom(rest.trim()).to_string(),
        priority,
        facility,
        severity,
        version: None,
        timestamp: None,
        hostname: None,
        app_name: None,
        proc_id: None,
        msg_id: None,
        structured_data: HashMap::new(),
    })
}

fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

/// The priority as Node's PRIORITY (`/^<(\d{1,3})>/`) reads it: one to three
/// digits and nothing else, so any value up to 999, with the facility
/// `priority / 8` and the severity `priority % 8`.
fn parse_syslog_pri(s: &str) -> (Option<u16>, Option<u16>, Option<u16>, &str) {
    let digits = s.strip_prefix('<').map_or(0, |after| {
        after.bytes().take_while(u8::is_ascii_digit).count()
    });
    let closed = s.as_bytes().get(digits + 1) == Some(&b'>');
    match s
        .get(1..=digits)
        .filter(|_| (1..=3).contains(&digits) && closed)
    {
        Some(text) => {
            let pri = text
                .bytes()
                .fold(0_u16, |pri, digit| pri * 10 + u16::from(digit - b'0'));
            (Some(pri), Some(pri / 8), Some(pri % 8), &s[digits + 2..])
        }
        None => (None, None, None, s),
    }
}

fn parse_rfc5424(
    raw: &str,
    rest: &str,
    priority: Option<u16>,
    facility: Option<u16>,
    severity: Option<u16>,
) -> Option<ParsedSyslogMessage> {
    let mut parts = Vec::with_capacity(7);
    let mut cursor = rest.trim_start();
    for _ in 0..6 {
        let ws = cursor.find(char::is_whitespace)?;
        parts.push(&cursor[..ws]);
        cursor = cursor[ws..].trim_start();
    }
    parts.push(cursor);

    let ver_str = parts[0];
    if ver_str.is_empty()
        || ver_str.len() > 3
        || ver_str.starts_with('0')
        || !ver_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let version = ver_str.parse::<u16>().ok()?;
    let ts_tok = parts[1];
    let timestamp = if ts_tok == "-" || ts_tok.eq_ignore_ascii_case("NILVALUE") {
        None
    } else {
        DateTime::parse_from_rfc3339(ts_tok)
            .ok()
            .map(|dt| dt.with_timezone(&Utc))
    };
    let opt_nil = |t: &str| {
        if t.is_empty() || t == "-" {
            None
        } else {
            Some(t.to_string())
        }
    };

    let (structured_data, msg) = parse_rfc5424_sd_and_msg(parts[6]);
    Some(ParsedSyslogMessage {
        raw: raw.to_string(),
        message: strip_bom(msg).to_string(),
        priority,
        facility,
        severity,
        version: Some(version),
        timestamp,
        hostname: opt_nil(parts[2]),
        app_name: opt_nil(parts[3]),
        proc_id: opt_nil(parts[4]),
        msg_id: opt_nil(parts[5]),
        structured_data,
    })
}

/// The structured data and the message after it. Well-formed elements are
/// read as Node's strict reader reads them (`\"`, `\\` and `\]` escapes,
/// unquoted values, one element after another).
/// Malformed ones are not: Node drops an element that is never closed, and
/// recovers a malformed closed one by bracket depth, keeping only its
/// `name=value` parameters and dropping it when it has none; this keeps
/// what it read of either. Node's recovery is not ported.
fn parse_rfc5424_sd_and_msg(input: &str) -> (HashMap<String, HashMap<String, String>>, &str) {
    let trimmed = input.trim_start();
    if let Some(after_dash) = trimmed.strip_prefix('-') {
        return (HashMap::new(), after_dash.trim_start());
    }
    if !trimmed.starts_with('[') {
        return (HashMap::new(), trimmed);
    }

    let mut sd_map: HashMap<String, HashMap<String, String>> = HashMap::new();
    let bytes = trimmed.as_bytes();
    // At an element's `[` each time round.
    let mut i = 0usize;

    loop {
        i += 1;
        let id_start = i;
        while i < bytes.len() && bytes[i] != b' ' && bytes[i] != b']' {
            i += 1;
        }
        let sd_id = trimmed[id_start..i].to_string();
        let mut params = HashMap::new();

        while i < bytes.len() && bytes[i] != b']' {
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            if i >= bytes.len() || bytes[i] == b']' {
                break;
            }
            let key_start = i;
            while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b']' && bytes[i] != b' ' {
                i += 1;
            }
            let key = trimmed[key_start..i].to_string();
            if i < bytes.len() && bytes[i] == b'=' {
                i += 1;
                if i < bytes.len() && bytes[i] == b'"' {
                    i += 1;
                    let mut val = String::new();
                    // `i` stays on a character boundary: it moves past whole
                    // characters, or past a backslash and the ASCII it escapes.
                    while let Some(ch) = trimmed[i..].chars().next() {
                        if ch == '\\' {
                            if let Some(&escaped @ (b'"' | b'\\' | b']')) = bytes.get(i + 1) {
                                val.push(char::from(escaped));
                                i += 2;
                                continue;
                            }
                        }
                        i += ch.len_utf8();
                        if ch == '"' {
                            break;
                        }
                        val.push(ch);
                    }
                    if !key.is_empty() {
                        params.insert(key, val);
                    }
                } else {
                    let val_start = i;
                    while i < bytes.len() && bytes[i] != b' ' && bytes[i] != b']' {
                        i += 1;
                    }
                    if !key.is_empty() {
                        params.insert(key, trimmed[val_start..i].to_string());
                    }
                }
            }
        }
        if i < bytes.len() && bytes[i] == b']' {
            i += 1;
        }
        if !sd_id.is_empty() {
            sd_map.insert(sd_id, params);
        }
        let next_non_ws = trimmed[i..].trim_start();
        if !next_non_ws.starts_with('[') {
            return (sd_map, next_non_ws);
        }
        i = trimmed.len() - next_non_ws.len();
    }
}

fn parse_rfc3164(
    raw: &str,
    rest: &str,
    priority: Option<u16>,
    facility: Option<u16>,
    severity: Option<u16>,
) -> Option<ParsedSyslogMessage> {
    let trimmed = rest.trim_start();
    // Expect "Mon DD HH:MM:SS ..." (min 15 chars)
    if trimmed.len() < 16 {
        return None;
    }
    let month_str = &trimmed[..3];
    let month = match month_str {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let after_mon = trimmed[3..].trim_start();
    let day_end = after_mon.find(char::is_whitespace)?;
    let day = after_mon[..day_end].parse::<u32>().ok()?;
    let after_day = after_mon[day_end..].trim_start();
    let time_end = after_day.find(char::is_whitespace)?;
    let time_tok = &after_day[..time_end];
    if time_tok.len() != 8 || time_tok.as_bytes()[2] != b':' || time_tok.as_bytes()[5] != b':' {
        return None;
    }
    let year = Utc::now().year();
    let stamp_str = format!("{year:04}-{month:02}-{day:02} {time_tok}");
    let timestamp = NaiveDateTime::parse_from_str(&stamp_str, "%Y-%m-%d %H:%M:%S")
        .ok()
        .map(|ndt| Utc.from_utc_datetime(&ndt));

    let after_time = after_day[time_end..].trim_start();
    let (host_or_tag, remainder) = match after_time.find(char::is_whitespace) {
        Some(idx) => (&after_time[..idx], after_time[idx..].trim_start()),
        None => (after_time, ""),
    };

    if host_or_tag.starts_with("CEF:") {
        return Some(ParsedSyslogMessage {
            raw: raw.to_string(),
            message: after_time.to_string(),
            priority,
            facility,
            severity,
            version: None,
            timestamp,
            hostname: None,
            app_name: None,
            proc_id: None,
            msg_id: None,
            structured_data: HashMap::new(),
        });
    }

    if let Some(tag_no_colon) = host_or_tag.strip_suffix(':') {
        let (app_name, proc_id) = split_syslog_tag(tag_no_colon);
        return Some(ParsedSyslogMessage {
            raw: raw.to_string(),
            message: strip_bom(remainder).to_string(),
            priority,
            facility,
            severity,
            version: None,
            timestamp,
            hostname: None,
            app_name: Some(app_name),
            proc_id,
            msg_id: None,
            structured_data: HashMap::new(),
        });
    }

    let hostname = Some(host_or_tag.to_string());
    if remainder.starts_with("CEF:") {
        return Some(ParsedSyslogMessage {
            raw: raw.to_string(),
            message: remainder.to_string(),
            priority,
            facility,
            severity,
            version: None,
            timestamp,
            hostname,
            app_name: None,
            proc_id: None,
            msg_id: None,
            structured_data: HashMap::new(),
        });
    }

    let (app_name, proc_id, msg) =
        if let Some((first, after_first)) = remainder.split_once(char::is_whitespace) {
            if let Some(tag_no_colon) = first.strip_suffix(':') {
                let (app, pid) = split_syslog_tag(tag_no_colon);
                (Some(app), pid, after_first.trim_start())
            } else if !first.contains('=') {
                if let Some(colon_idx) = first.find(':') {
                    let (app, pid) = split_syslog_tag(&first[..colon_idx]);
                    let after_colon = &remainder[colon_idx + 1..];
                    (Some(app), pid, after_colon.trim_start())
                } else {
                    let (app, pid) = split_syslog_tag(first);
                    (Some(app), pid, after_first.trim_start())
                }
            } else {
                (None, None, remainder)
            }
        } else if let Some(tag_no_colon) = remainder.strip_suffix(':') {
            let (app, pid) = split_syslog_tag(tag_no_colon);
            (Some(app), pid, "")
        } else {
            (None, None, remainder)
        };

    Some(ParsedSyslogMessage {
        raw: raw.to_string(),
        message: strip_bom(msg).to_string(),
        priority,
        facility,
        severity,
        version: None,
        timestamp,
        hostname,
        app_name,
        proc_id,
        msg_id: None,
        structured_data: HashMap::new(),
    })
}

fn split_syslog_tag(tag: &str) -> (String, Option<String>) {
    if let Some(open) = tag.find('[') {
        if let Some(close) = tag[open + 1..].find(']') {
            let app = tag[..open].trim().to_string();
            let pid = tag[open + 1..open + 1 + close].trim();
            return (
                app,
                if pid.is_empty() {
                    None
                } else {
                    Some(pid.to_string())
                },
            );
        }
    }
    (tag.trim().to_string(), None)
}

/// Converts a `ParsedSyslogMessage` to a ClickHouse `LogItemV3` JSON row.
pub fn syslog_to_log_row(project_id: &str, msg: &ParsedSyslogMessage) -> Value {
    let now_iso = Utc::now().to_rfc3339();
    let time = msg
        .timestamp
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_else(|| now_iso.clone());
    let (sev_text, sev_num) = syslog_severity_to_otel(msg.severity);
    let mut attrs = Map::new();
    if let Some(f) = msg.facility {
        attrs.insert("syslog.facility".to_string(), json!(f.to_string()));
    }
    if let Some(s) = msg.severity {
        attrs.insert("syslog.severity".to_string(), json!(s.to_string()));
    }
    if let Some(ref h) = msg.hostname {
        attrs.insert("host.name".to_string(), json!(h));
    }
    if let Some(ref a) = msg.app_name {
        attrs.insert("syslog.app_name".to_string(), json!(a));
    }
    if let Some(ref p) = msg.proc_id {
        attrs.insert("syslog.proc_id".to_string(), json!(p));
    }
    if let Some(ref m) = msg.msg_id {
        attrs.insert("syslog.msg_id".to_string(), json!(m));
    }
    for (sd_id, params) in &msg.structured_data {
        for (k, v) in params {
            attrs.insert(format!("syslog.sd.{sd_id}.{k}"), json!(v));
        }
    }

    json!({
        "projectId": project_id,
        "time": time,
        "observedTime": now_iso,
        "severityText": sev_text,
        "severityNumber": sev_num,
        "body": msg.message,
        "attributes": attrs,
        "source": "syslog",
    })
}

fn syslog_severity_to_otel(sev: Option<u16>) -> (&'static str, u8) {
    match sev {
        Some(0 | 1) => ("FATAL", 21),
        Some(2 | 3) => ("ERROR", 17),
        Some(4) => ("WARN", 13),
        Some(5 | 6) => ("INFO", 9),
        Some(7) => ("DEBUG", 5),
        _ => ("INFO", 9),
    }
}

async fn syslog_http_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = read_oneuptime_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Syslog,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy.project_id, IngestSignal::Logs)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let text = String::from_utf8_lossy(&decoded);
    let mut rows = Vec::new();
    // Accept either JSON array/object carrying syslog lines or raw newline-delimited syslog lines
    if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(text.trim()) {
        for item in arr {
            let line = item
                .as_str()
                .map(ToString::to_string)
                .or_else(|| {
                    item.get("message")
                        .or_else(|| item.get("raw"))
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
                .unwrap_or_else(|| item.to_string());
            if let Some(parsed) = parse_syslog_message(&line) {
                rows.push(syslog_to_log_row(&policy.project_id, &parsed));
            }
        }
    } else {
        for line in text.lines() {
            if let Some(parsed) = parse_syslog_message(line) {
                rows.push(syslog_to_log_row(&policy.project_id, &parsed));
            }
        }
    }

    write_rows_http(state.ingest_buffer.as_ref(), "LogItemV3", &rows).await?;
    Ok((StatusCode::OK, Json(json!({ "ingested": rows.len() }))).into_response())
}

/// UDP and TCP Syslog listener supporting RFC 3164 & RFC 5424 (including RFC 6587 octet counting).
#[derive(Clone)]
pub struct SyslogListener {
    project_id: String,
    buffer: Arc<dyn IngestBuffer>,
}

impl std::fmt::Debug for SyslogListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyslogListener")
            .field("project_id", &self.project_id)
            .field("buffered_bytes", &self.buffer.buffered_bytes())
            .finish()
    }
}

impl SyslogListener {
    /// Creates a `SyslogListener` targeting `project_id` and `buffer`.
    pub fn new(project_id: impl Into<String>, buffer: Arc<dyn IngestBuffer>) -> Self {
        Self {
            project_id: project_id.into(),
            buffer,
        }
    }

    /// Processes a single UDP datagram containing one or more syslog lines.
    pub async fn handle_udp_datagram(&self, datagram: &[u8]) -> Result<usize, WireCodecError> {
        let text = String::from_utf8_lossy(datagram);
        let mut rows = Vec::new();
        for line in text.lines() {
            if let Some(parsed) = parse_syslog_message(line) {
                rows.push(syslog_to_log_row(&self.project_id, &parsed));
            }
        }
        let count = rows.len();
        write_ch_rows(self.buffer.as_ref(), "LogItemV3", &rows).await?;
        Ok(count)
    }

    /// Runs a UDP receive loop on `socket` until `shutdown` signals.
    pub async fn serve_udp(
        &self,
        socket: UdpSocket,
        mut shutdown: tokio::sync::oneshot::Receiver<()>,
    ) -> std::io::Result<()> {
        let mut buf = vec![0u8; 65_536];
        loop {
            tokio::select! {
                _ = &mut shutdown => return Ok(()),
                recv = socket.recv_from(&mut buf) => {
                    let (n, _) = recv?;
                    let _ = self.handle_udp_datagram(&buf[..n]).await;
                }
            }
        }
    }

    /// Handles a single TCP syslog stream supporting RFC 6587 octet-counting and LF framing.
    pub async fn handle_tcp_stream<S: AsyncRead + Unpin>(
        &self,
        stream: S,
    ) -> Result<usize, WireCodecError> {
        let mut reader = BufReader::new(stream);
        let mut rows = Vec::new();
        loop {
            let buf = reader
                .fill_buf()
                .await
                .map_err(|e| WireCodecError::Decompression(e.to_string()))?;
            if buf.is_empty() {
                break;
            }
            // RFC 6587 octet-counted frame: `<digits> <payload>`
            if buf[0].is_ascii_digit() {
                if let Some(sp) = buf.iter().position(|&b| b == b' ') {
                    if let Ok(len_str) = std::str::from_utf8(&buf[..sp]) {
                        if let Ok(frame_len) = len_str.parse::<usize>() {
                            if frame_len <= 1024 * 1024 {
                                reader.consume(sp + 1);
                                let mut frame = vec![0u8; frame_len];
                                reader
                                    .read_exact(&mut frame)
                                    .await
                                    .map_err(|e| WireCodecError::Decompression(e.to_string()))?;
                                let line = String::from_utf8_lossy(&frame);
                                if let Some(parsed) = parse_syslog_message(&line) {
                                    rows.push(syslog_to_log_row(&self.project_id, &parsed));
                                }
                                continue;
                            }
                        }
                    }
                }
            }
            // fill_buf had bytes, so this reads at least one of them.
            let mut line = String::new();
            reader
                .read_line(&mut line)
                .await
                .map_err(|e| WireCodecError::Decompression(e.to_string()))?;
            if let Some(parsed) = parse_syslog_message(&line) {
                rows.push(syslog_to_log_row(&self.project_id, &parsed));
            }
        }
        let count = rows.len();
        write_ch_rows(self.buffer.as_ref(), "LogItemV3", &rows).await?;
        Ok(count)
    }

    /// Serves TCP syslog connections on `listener` until `shutdown` signals.
    pub async fn serve_tcp(
        self: Arc<Self>,
        listener: TcpListener,
        mut shutdown: tokio::sync::oneshot::Receiver<()>,
    ) -> std::io::Result<()> {
        loop {
            tokio::select! {
                _ = &mut shutdown => return Ok(()),
                accepted = listener.accept() => {
                    let (stream, _) = accepted?;
                    let this = Arc::clone(&self);
                    tokio::spawn(async move {
                        let _ = this.handle_tcp_stream(stream).await;
                    });
                }
            }
        }
    }
}

// ============================================================================
// 3. Pure-Rust MQTT v3.1.1 Broker (TCP `:1883` + Axum WebSocket `/mqtt`)
// ============================================================================

/// MQTT v3.1.1 CONNACK return code: connection accepted.
pub const MQTT_CONNACK_ACCEPTED: u8 = 0;
/// MQTT v3.1.1 CONNACK return code: server unavailable / max connections.
pub const MQTT_CONNACK_UNAVAILABLE: u8 = 3;
/// MQTT v3.1.1 CONNACK return code: bad username or password.
pub const MQTT_CONNACK_BAD_CREDENTIALS: u8 = 4;
/// MQTT v3.1.1 SUBACK failure code: subscription denied.
pub const MQTT_SUBACK_FAILURE: u8 = 0x80;

/// Decoded MQTT v3.1.1 control packet.
#[derive(Clone, PartialEq, Eq)]
pub enum MqttPacket {
    /// Client CONNECT packet.
    Connect {
        /// Client identifier.
        client_id: String,
        /// Optional username.
        username: Option<String>,
        /// Optional password bytes.
        password: Option<Vec<u8>>,
        /// Optional Last Will `(topic, payload)`.
        will: Option<(String, Vec<u8>)>,
        /// Keep-alive seconds.
        keep_alive: u16,
    },
    /// Server CONNACK packet.
    ConnAck {
        /// Session present flag.
        session_present: bool,
        /// Return code (`0`, `3`, `4`).
        return_code: u8,
    },
    /// PUBLISH packet (QoS 0 or QoS 1).
    Publish {
        /// Topic string.
        topic: String,
        /// QoS level (0 or 1).
        qos: u8,
        /// Packet ID (present when `qos >= 1`).
        packet_id: Option<u16>,
        /// Payload bytes.
        payload: Vec<u8>,
    },
    /// PUBACK packet for QoS 1.
    PubAck {
        /// Acknowledged packet ID.
        packet_id: u16,
    },
    /// SUBSCRIBE packet.
    Subscribe {
        /// Packet ID.
        packet_id: u16,
        /// Requested topic filters.
        topics: Vec<String>,
    },
    /// SUBACK packet.
    SubAck {
        /// Packet ID.
        packet_id: u16,
        /// Return codes (always `0x80` denied on OneUptime ingest broker).
        return_codes: Vec<u8>,
    },
    /// PINGREQ packet.
    PingReq,
    /// PINGRESP packet.
    PingResp,
    /// DISCONNECT packet.
    Disconnect,
}

impl std::fmt::Debug for MqttPacket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect {
                client_id,
                username,
                password,
                will,
                keep_alive,
            } => f
                .debug_struct("Connect")
                .field("client_id", client_id)
                .field("username", username)
                .field("password", &password.as_ref().map(|_| "[REDACTED]"))
                .field("will", will)
                .field("keep_alive", keep_alive)
                .finish(),
            Self::ConnAck {
                session_present,
                return_code,
            } => f
                .debug_struct("ConnAck")
                .field("session_present", session_present)
                .field("return_code", return_code)
                .finish(),
            Self::Publish {
                topic,
                qos,
                packet_id,
                payload,
            } => f
                .debug_struct("Publish")
                .field("topic", topic)
                .field("qos", qos)
                .field("packet_id", packet_id)
                .field("payload", payload)
                .finish(),
            Self::PubAck { packet_id } => f
                .debug_struct("PubAck")
                .field("packet_id", packet_id)
                .finish(),
            Self::Subscribe { packet_id, topics } => f
                .debug_struct("Subscribe")
                .field("packet_id", packet_id)
                .field("topics", topics)
                .finish(),
            Self::SubAck {
                packet_id,
                return_codes,
            } => f
                .debug_struct("SubAck")
                .field("packet_id", packet_id)
                .field("return_codes", return_codes)
                .finish(),
            Self::PingReq => f.write_str("PingReq"),
            Self::PingResp => f.write_str("PingResp"),
            Self::Disconnect => f.write_str("Disconnect"),
        }
    }
}

impl MqttPacket {
    /// Encodes an MQTT v3.1.1 packet into raw wire bytes.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::ConnAck {
                session_present,
                return_code,
            } => vec![0x20, 0x02, u8::from(*session_present), *return_code],
            Self::PubAck { packet_id } => {
                let [hi, lo] = packet_id.to_be_bytes();
                vec![0x40, 0x02, hi, lo]
            }
            Self::SubAck {
                packet_id,
                return_codes,
            } => {
                let mut body = Vec::with_capacity(2 + return_codes.len());
                body.extend_from_slice(&packet_id.to_be_bytes());
                body.extend_from_slice(return_codes);
                mqtt_frame(0x90, &body)
            }
            Self::PingReq => vec![0xc0, 0x00],
            Self::PingResp => vec![0xd0, 0x00],
            Self::Disconnect => vec![0xe0, 0x00],
            Self::Connect {
                client_id,
                username,
                password,
                will,
                keep_alive,
            } => {
                let mut body = Vec::new();
                mqtt_write_str(&mut body, "MQTT");
                body.push(4); // v3.1.1
                let mut flags = 0x02u8; // clean session
                if will.is_some() {
                    flags |= 0x04;
                }
                if username.is_some() {
                    flags |= 0x80;
                }
                if password.is_some() {
                    flags |= 0x40;
                }
                body.push(flags);
                body.extend_from_slice(&keep_alive.to_be_bytes());
                mqtt_write_str(&mut body, client_id);
                if let Some((w_topic, w_msg)) = will {
                    mqtt_write_str(&mut body, w_topic);
                    body.extend_from_slice(&(w_msg.len() as u16).to_be_bytes());
                    body.extend_from_slice(w_msg);
                }
                if let Some(u) = username {
                    mqtt_write_str(&mut body, u);
                }
                if let Some(p) = password {
                    body.extend_from_slice(&(p.len() as u16).to_be_bytes());
                    body.extend_from_slice(p);
                }
                mqtt_frame(0x10, &body)
            }
            Self::Publish {
                topic,
                qos,
                packet_id,
                payload,
            } => {
                let mut body = Vec::new();
                mqtt_write_str(&mut body, topic);
                if *qos > 0 {
                    body.extend_from_slice(&packet_id.unwrap_or(1).to_be_bytes());
                }
                body.extend_from_slice(payload);
                let header_byte = 0x30 | ((*qos & 0x03) << 1);
                mqtt_frame(header_byte, &body)
            }
            Self::Subscribe { packet_id, topics } => {
                let mut body = Vec::new();
                body.extend_from_slice(&packet_id.to_be_bytes());
                for t in topics {
                    mqtt_write_str(&mut body, t);
                    body.push(0); // requested QoS 0
                }
                mqtt_frame(0x82, &body)
            }
        }
    }

    /// Decodes a single MQTT v3.1.1 packet from `bytes`, returning `(packet, bytes_consumed)`.
    pub fn decode(bytes: &[u8]) -> Result<(Self, usize), String> {
        if bytes.len() < 2 {
            return Err("truncated mqtt packet".to_string());
        }
        let header = bytes[0];
        let packet_type = header >> 4;
        let flags = header & 0x0f;

        // Decode MQTT variable-byte Remaining Length (1..=4 bytes)
        let mut multiplier: usize = 1;
        let mut rem_len: usize = 0;
        let mut pos: usize = 1;
        loop {
            let Some(&b) = bytes.get(pos) else {
                return Err("truncated remaining length".to_string());
            };
            pos += 1;
            rem_len = rem_len.saturating_add(usize::from(b & 0x7f).saturating_mul(multiplier));
            if (b & 0x80) == 0 {
                break;
            }
            multiplier = multiplier.saturating_mul(128);
            if pos > 4 || multiplier > 128 * 128 * 128 {
                return Err("malformed mqtt remaining length".to_string());
            }
        }

        if rem_len > MQTT_MAX_PACKET_BYTES {
            return Err("mqtt packet exceeds maximum size".to_string());
        }
        let total = pos.saturating_add(rem_len);
        if total > bytes.len() {
            return Err("incomplete mqtt packet body".to_string());
        }
        let body = &bytes[pos..total];

        let pkt = match packet_type {
            1 => {
                let mut c = 0;
                let proto = mqtt_read_str(body, &mut c)?;
                if proto != "MQTT" && proto != "MQIsdp" {
                    return Err(format!("unsupported protocol {proto}"));
                }
                let _level = *body.get(c).ok_or("missing proto level")?;
                let conn_flags = *body.get(c + 1).ok_or("missing connect flags")?;
                let ka_hi = *body.get(c + 2).ok_or("missing keepalive")?;
                let ka_lo = *body.get(c + 3).ok_or("missing keepalive")?;
                let keep_alive = u16::from_be_bytes([ka_hi, ka_lo]);
                c += 4;
                let client_id = mqtt_read_str(body, &mut c)?;
                let will = if (conn_flags & 0x04) != 0 {
                    let w_topic = mqtt_read_str(body, &mut c)?;
                    let w_msg = mqtt_read_bin(body, &mut c)?;
                    Some((w_topic, w_msg))
                } else {
                    None
                };
                let username = if (conn_flags & 0x80) != 0 {
                    Some(mqtt_read_str(body, &mut c)?)
                } else {
                    None
                };
                let password = if (conn_flags & 0x40) != 0 {
                    Some(mqtt_read_bin(body, &mut c)?)
                } else {
                    None
                };
                Self::Connect {
                    client_id,
                    username,
                    password,
                    will,
                    keep_alive,
                }
            }
            2 => {
                if body.len() < 2 {
                    return Err("truncated CONNACK".to_string());
                }
                Self::ConnAck {
                    session_present: (body[0] & 0x01) != 0,
                    return_code: body[1],
                }
            }
            3 => {
                let qos = (flags >> 1) & 0x03;
                let mut c = 0;
                let topic = mqtt_read_str(body, &mut c)?;
                let packet_id = if qos > 0 {
                    if c + 2 > body.len() {
                        return Err("missing PUBLISH packet_id".to_string());
                    }
                    let id = u16::from_be_bytes([body[c], body[c + 1]]);
                    c += 2;
                    Some(id)
                } else {
                    None
                };
                let payload = body[c..].to_vec();
                Self::Publish {
                    topic,
                    qos,
                    packet_id,
                    payload,
                }
            }
            4 => {
                if body.len() < 2 {
                    return Err("truncated PUBACK".to_string());
                }
                Self::PubAck {
                    packet_id: u16::from_be_bytes([body[0], body[1]]),
                }
            }
            8 => {
                if body.len() < 2 {
                    return Err("truncated SUBSCRIBE".to_string());
                }
                let packet_id = u16::from_be_bytes([body[0], body[1]]);
                let mut c = 2;
                let mut topics = Vec::new();
                while c < body.len() {
                    let filter = mqtt_read_str(body, &mut c)?;
                    if c >= body.len() {
                        return Err("missing SUBSCRIBE QoS byte".to_string());
                    }
                    c += 1; // requested QoS
                    topics.push(filter);
                }
                Self::Subscribe { packet_id, topics }
            }
            9 => {
                if body.len() < 2 {
                    return Err("truncated SUBACK".to_string());
                }
                Self::SubAck {
                    packet_id: u16::from_be_bytes([body[0], body[1]]),
                    return_codes: body[2..].to_vec(),
                }
            }
            12 => Self::PingReq,
            13 => Self::PingResp,
            14 => Self::Disconnect,
            other => return Err(format!("unsupported mqtt packet type {other}")),
        };
        Ok((pkt, total))
    }
}

fn mqtt_frame(header_byte: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 5);
    out.push(header_byte);
    let mut len = body.len();
    loop {
        let mut encoded = (len % 128) as u8;
        len /= 128;
        if len > 0 {
            encoded |= 0x80;
        }
        out.push(encoded);
        if len == 0 {
            break;
        }
    }
    out.extend_from_slice(body);
    out
}

fn mqtt_write_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    out.extend_from_slice(bytes);
}

fn mqtt_read_bin(body: &[u8], cursor: &mut usize) -> Result<Vec<u8>, String> {
    if *cursor + 2 > body.len() {
        return Err("truncated mqtt binary length".to_string());
    }
    let len = usize::from(u16::from_be_bytes([body[*cursor], body[*cursor + 1]]));
    *cursor += 2;
    if *cursor + len > body.len() {
        return Err("truncated mqtt binary payload".to_string());
    }
    let slice = body[*cursor..*cursor + len].to_vec();
    *cursor += len;
    Ok(slice)
}

fn mqtt_read_str(body: &[u8], cursor: &mut usize) -> Result<String, String> {
    let bin = mqtt_read_bin(body, cursor)?;
    String::from_utf8(bin).map_err(|e| format!("invalid utf8 in mqtt string: {e}"))
}

#[derive(Clone)]
enum MqttSessionAuth {
    ServerKey {
        project_id: String,
        key_id: String,
        secret_digest: String,
    },
    Device {
        project_id: String,
        credential_id: String,
        fleet_name: String,
        external_id: String,
        secret_digest: String,
    },
}

impl std::fmt::Debug for MqttSessionAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ServerKey {
                project_id, key_id, ..
            } => f
                .debug_struct("ServerKey")
                .field("project_id", project_id)
                .field("key_id", key_id)
                .field("secret_digest", &"[REDACTED]")
                .finish(),
            Self::Device {
                project_id,
                credential_id,
                fleet_name,
                external_id,
                ..
            } => f
                .debug_struct("Device")
                .field("project_id", project_id)
                .field("credential_id", credential_id)
                .field("fleet_name", fleet_name)
                .field("external_id", external_id)
                .field("secret_digest", &"[REDACTED]")
                .finish(),
        }
    }
}

/// Pure-Rust MQTT v3.1.1 ingestion broker (replaces Node `aedes`).
pub struct MqttBroker {
    key_store: Arc<dyn TelemetryKeyStore>,
    ingest_buffer: Arc<dyn IngestBuffer>,
    max_connections: usize,
    active_connections: AtomicUsize,
}

impl std::fmt::Debug for MqttBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MqttBroker")
            .field("max_connections", &self.max_connections)
            .field(
                "active_connections",
                &self.active_connections.load(Ordering::SeqCst),
            )
            .field("buffered_bytes", &self.ingest_buffer.buffered_bytes())
            .finish()
    }
}

/// Whether Node's key guard refuses `policy` over MQTT
/// (`TelemetryIngestionKeyGuard.getRefusal`): a key that is off or expired,
/// and a browser or mobile key, which MQTT is not a surface of.
fn is_refused_for_mqtt(policy: &crate::auth::TelemetryKeyPolicy) -> bool {
    !policy.enabled || policy.expired || policy.key_type != KeyType::Server
}

impl MqttBroker {
    /// Creates a new `MqttBroker` capped at `max_connections` concurrent sessions.
    pub fn new(
        key_store: Arc<dyn TelemetryKeyStore>,
        ingest_buffer: Arc<dyn IngestBuffer>,
        max_connections: usize,
    ) -> Self {
        Self {
            key_store,
            ingest_buffer,
            max_connections: max_connections.max(1),
            active_connections: AtomicUsize::new(0),
        }
    }

    /// Returns current active MQTT client connections.
    pub fn active_connections(&self) -> usize {
        self.active_connections.load(Ordering::SeqCst)
    }

    /// The session a CONNECT opens, as Node's `resolveAuthContext` finds it:
    /// a device's credential (user name the credential's id, password its
    /// secret), else a server ingestion key (the password, or the user name
    /// when there is none). What the key store throws is Node's: a project
    /// that may not send, and a datastore that cannot be read.
    async fn authenticate_connect(
        &self,
        username: Option<&str>,
        password: Option<&[u8]>,
    ) -> Result<Option<MqttSessionAuth>, IngestionKeyError> {
        let user_text = username.map(str::trim).unwrap_or("");
        let pass_text = password
            .map(|p| String::from_utf8_lossy(p).trim().to_string())
            .unwrap_or_default();

        if is_uuid(user_text) {
            if let Some(cred) = self.key_store.find_iot_device(user_text).await? {
                let digest = secret_digest(&pass_text);
                if !is_uuid(&pass_text) || !secret_digests_match(&digest, &cred.secret_digest) {
                    return Ok(None);
                }
                self.key_store.admit_project(&cred.project_id).await?;
                let (store, credential_id) = (self.key_store.clone(), cred.credential_id.clone());
                tokio::spawn(async move { store.mark_device_connected(&credential_id).await });
                return Ok(Some(MqttSessionAuth::Device {
                    project_id: cred.project_id,
                    credential_id: cred.credential_id,
                    fleet_name: cred.fleet_name,
                    external_id: cred.external_id,
                    secret_digest: digest,
                }));
            }
        }

        let candidate = if pass_text.is_empty() {
            user_text
        } else {
            pass_text.as_str()
        };
        if !is_uuid(candidate) {
            return Ok(None);
        }
        let Some(policy) = self.key_store.find_key_by_secret(candidate).await? else {
            return Ok(None);
        };
        if is_refused_for_mqtt(&policy) {
            return Ok(None);
        }
        let digest = secret_digest(candidate);
        if !self
            .is_current_key(&policy.project_id, &policy.id, &digest)
            .await?
        {
            return Ok(None);
        }
        Ok(Some(MqttSessionAuth::ServerKey {
            project_id: policy.project_id,
            key_id: policy.id,
            secret_digest: digest,
        }))
    }

    /// Whether the key `key_id` of `project_id` can still send with the
    /// secret whose digest is `digest` (`getCurrentIngestionKeyPolicy`).
    async fn is_current_key(
        &self,
        project_id: &str,
        key_id: &str,
        digest: &str,
    ) -> Result<bool, IngestionKeyError> {
        let current = self.key_store.current_key(key_id, digest).await?;
        Ok(current.is_some_and(|current| {
            current.project_id.eq_ignore_ascii_case(project_id) && !is_refused_for_mqtt(&current)
        }))
    }

    /// Whether the open session can still send, checked before each PUBLISH
    /// as Node's `handleAuthorizePublish` checks it: the credential or key
    /// as it now stands, then the project's admission.
    async fn revalidate_session(&self, auth: &MqttSessionAuth) -> Result<bool, IngestionKeyError> {
        let (project_id, live) = match auth {
            MqttSessionAuth::Device {
                project_id,
                credential_id,
                secret_digest,
                ..
            } => {
                let live = self.key_store.find_iot_device(credential_id).await?;
                let live = live.is_some_and(|live| {
                    live.project_id.eq_ignore_ascii_case(project_id)
                        && secret_digests_match(&live.secret_digest, secret_digest)
                });
                (project_id, live)
            }
            MqttSessionAuth::ServerKey {
                project_id,
                key_id,
                secret_digest,
            } => (
                project_id,
                self.is_current_key(project_id, key_id, secret_digest)
                    .await?,
            ),
        };
        if live {
            self.key_store.admit_project(project_id).await?;
        }
        Ok(live)
    }

    async fn ingest_publish(&self, auth: &MqttSessionAuth, topic: &str, payload: &[u8]) -> bool {
        if !self.revalidate_session(auth).await.unwrap_or(false) {
            return false;
        }

        let (project_id, allowed_scope) = match auth {
            MqttSessionAuth::ServerKey { project_id, .. } => (project_id.as_str(), None),
            MqttSessionAuth::Device {
                project_id,
                fleet_name,
                external_id,
                ..
            } => (
                project_id.as_str(),
                Some((fleet_name.as_str(), external_id.as_str())),
            ),
        };

        let parts: Vec<&str> = topic.split('/').collect();
        if let Some((fleet, device)) = allowed_scope {
            // Must publish under `oneuptime/<fleet>/<device>/...`
            if parts.len() < 4
                || parts[0] != "oneuptime"
                || !parts[1].eq_ignore_ascii_case(fleet)
                || parts[2] != device
            {
                // Drop out-of-scope publish without disconnecting (no MQTT NACK)
                return true;
            }
        }

        let rows = mqtt_payload_to_metric_rows(project_id, topic, payload);
        if rows.is_empty() {
            return true;
        }
        let taken = write_ch_rows(self.ingest_buffer.as_ref(), "MetricItemV3", &rows)
            .await
            .is_ok();
        // A publish taken with a key is a use of the key, as Node stamps it
        // (`TelemetryIngestionKeyLastUsed.stamp`), without holding the publish.
        if let (true, MqttSessionAuth::ServerKey { key_id, .. }) = (taken, auth) {
            let (store, key_id) = (self.key_store.clone(), key_id.clone());
            tokio::spawn(async move { store.mark_key_used(&key_id).await });
        }
        true
    }

    /// Handles a raw TCP (or any `AsyncRead + AsyncWrite`) MQTT v3.1.1 connection.
    pub async fn handle_stream<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        mut stream: S,
    ) -> std::io::Result<()> {
        let prev = self.active_connections.fetch_add(1, Ordering::SeqCst);
        let over_limit = prev >= self.max_connections;

        let result = self.run_stream_session(&mut stream, over_limit).await;
        self.active_connections.fetch_sub(1, Ordering::SeqCst);
        result
    }

    async fn process_session_packet(
        &self,
        pkt: MqttPacket,
        over_limit: bool,
        auth: &mut Option<MqttSessionAuth>,
        will: &mut Option<(String, Vec<u8>)>,
        suppress_will: &mut bool,
    ) -> (Option<MqttPacket>, bool) {
        match pkt {
            MqttPacket::Connect {
                username,
                password,
                will: w,
                ..
            } => {
                if auth.is_some() {
                    return (None, true);
                }
                if over_limit {
                    return (
                        Some(MqttPacket::ConnAck {
                            session_present: false,
                            return_code: MQTT_CONNACK_UNAVAILABLE,
                        }),
                        true,
                    );
                }
                match self
                    .authenticate_connect(username.as_deref(), password.as_deref())
                    .await
                {
                    Ok(Some(ctx)) => {
                        *auth = Some(ctx);
                        *will = w;
                        (
                            Some(MqttPacket::ConnAck {
                                session_present: false,
                                return_code: MQTT_CONNACK_ACCEPTED,
                            }),
                            false,
                        )
                    }
                    Ok(None)
                    | Err(
                        IngestionKeyError::ProjectBlocked(_)
                        | IngestionKeyError::PaymentRequired(_),
                    ) => (
                        Some(MqttPacket::ConnAck {
                            session_present: false,
                            return_code: MQTT_CONNACK_BAD_CREDENTIALS,
                        }),
                        true,
                    ),
                    Err(IngestionKeyError::Unavailable(_)) => (
                        Some(MqttPacket::ConnAck {
                            session_present: false,
                            return_code: MQTT_CONNACK_UNAVAILABLE,
                        }),
                        true,
                    ),
                }
            }
            MqttPacket::Publish {
                topic,
                qos,
                packet_id,
                payload,
            } => {
                let Some(ctx) = auth.as_ref() else {
                    return (None, true);
                };
                if !self.ingest_publish(ctx, &topic, &payload).await {
                    *suppress_will = true;
                    return (None, true);
                }
                let ack = if qos == 1 {
                    packet_id.map(|pid| MqttPacket::PubAck { packet_id: pid })
                } else {
                    None
                };
                (ack, false)
            }
            MqttPacket::Subscribe { packet_id, topics } => {
                if auth.is_none() {
                    return (None, true);
                }
                (
                    Some(MqttPacket::SubAck {
                        packet_id,
                        return_codes: vec![MQTT_SUBACK_FAILURE; topics.len()],
                    }),
                    false,
                )
            }
            MqttPacket::PingReq => {
                if auth.is_none() {
                    return (None, true);
                }
                (Some(MqttPacket::PingResp), false)
            }
            MqttPacket::Disconnect => {
                *suppress_will = true;
                (None, true)
            }
            _ => (None, auth.is_none()),
        }
    }

    async fn run_stream_session<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: &mut S,
        over_limit: bool,
    ) -> std::io::Result<()> {
        let mut buf = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        let mut auth: Option<MqttSessionAuth> = None;
        let mut will: Option<(String, Vec<u8>)> = None;
        let mut suppress_will = false;

        'session: loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.len() > MQTT_MAX_PACKET_BYTES {
                break;
            }
            loop {
                match MqttPacket::decode(&buf) {
                    Ok((pkt, used)) => {
                        buf.drain(..used);
                        let (reply, should_close) = self
                            .process_session_packet(
                                pkt,
                                over_limit,
                                &mut auth,
                                &mut will,
                                &mut suppress_will,
                            )
                            .await;
                        if let Some(out) = reply {
                            stream.write_all(&out.encode()).await?;
                        }
                        if should_close {
                            break 'session;
                        }
                    }
                    Err(msg) if msg.contains("incomplete") || msg.contains("truncated") => break,
                    Err(_) => break 'session,
                }
            }
        }

        if !suppress_will {
            if let (Some(ctx), Some((w_topic, w_payload))) = (auth, will) {
                let _ = self.ingest_publish(&ctx, &w_topic, &w_payload).await;
            }
        }
        Ok(())
    }

    /// Serves raw TCP MQTT connections on `listener` until `shutdown` fires.
    pub async fn serve_tcp(
        self: Arc<Self>,
        listener: TcpListener,
        mut shutdown: tokio::sync::oneshot::Receiver<()>,
    ) -> std::io::Result<()> {
        loop {
            tokio::select! {
                _ = &mut shutdown => return Ok(()),
                accepted = listener.accept() => {
                    let (stream, _) = accepted?;
                    let broker = Arc::clone(&self);
                    tokio::spawn(async move {
                        let _ = broker.handle_stream(stream).await;
                    });
                }
            }
        }
    }

    /// Handles an upgraded Axum WebSocket MQTT session (`/mqtt`).
    pub async fn handle_websocket(&self, mut ws: WebSocket) {
        let prev = self.active_connections.fetch_add(1, Ordering::SeqCst);
        let over_limit = prev >= self.max_connections;
        let mut auth: Option<MqttSessionAuth> = None;
        let mut will: Option<(String, Vec<u8>)> = None;
        let mut suppress_will = false;
        let mut buf = Vec::new();

        'ws: while let Some(Ok(msg)) = ws.recv().await {
            match msg {
                WsMessage::Binary(data) => {
                    buf.extend_from_slice(&data);
                    if buf.len() > MQTT_MAX_PACKET_BYTES {
                        break;
                    }
                    while let Ok((pkt, used)) = MqttPacket::decode(&buf) {
                        buf.drain(..used);
                        let (reply, should_close) = self
                            .process_session_packet(
                                pkt,
                                over_limit,
                                &mut auth,
                                &mut will,
                                &mut suppress_will,
                            )
                            .await;
                        if let Some(out) = reply {
                            let _ = ws.send(WsMessage::Binary(out.encode().into())).await;
                        }
                        if should_close {
                            break 'ws;
                        }
                    }
                }
                WsMessage::Close(_) => break,
                _ => {}
            }
        }

        if !suppress_will {
            if let (Some(ctx), Some((w_topic, w_payload))) = (auth, will) {
                let _ = self.ingest_publish(&ctx, &w_topic, &w_payload).await;
            }
        }
        self.active_connections.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn mqtt_ws_upgrade(State(broker): State<Arc<MqttBroker>>, ws: WebSocketUpgrade) -> Response {
    ws.protocols(["mqtt"])
        .on_upgrade(move |socket| async move { broker.handle_websocket(socket).await })
}

fn mqtt_payload_to_metric_rows(project_id: &str, topic: &str, payload: &[u8]) -> Vec<Value> {
    let now_iso = Utc::now().to_rfc3339();
    let text = match std::str::from_utf8(payload) {
        Ok(s) => s.trim(),
        Err(_) => return Vec::new(),
    };
    if text.is_empty() {
        return Vec::new();
    }

    let mut attrs = Map::new();
    attrs.insert("mqtt.topic".to_string(), json!(topic));
    let parts: Vec<&str> = topic.split('/').collect();
    if parts.len() >= 3 && parts[0] == "oneuptime" {
        attrs.insert("iot.fleet".to_string(), json!(parts[1]));
        attrs.insert("device.id".to_string(), json!(parts[2]));
    }

    if topic.ends_with("/status") {
        let up = match text.to_ascii_lowercase().as_str() {
            "online" | "1" | "true" => Some(1.0),
            "offline" | "0" | "false" => Some(0.0),
            _ => None,
        };
        if let Some(v) = up {
            return vec![json!({
                "projectId": project_id,
                "time": now_iso,
                "name": "iot_device_up",
                "value": v,
                "attributes": attrs,
                "source": "mqtt",
            })];
        }
    }

    if let Ok(num) = text.parse::<f64>() {
        if num.is_finite() {
            let metric_name = parts.last().copied().unwrap_or("mqtt_value");
            return vec![json!({
                "projectId": project_id,
                "time": now_iso,
                "name": metric_name,
                "value": num,
                "attributes": attrs,
                "source": "mqtt",
            })];
        }
    }

    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(text) {
        let mut rows = Vec::new();
        for (k, v) in map {
            if let Some(num) = v.as_f64().filter(|n| n.is_finite()) {
                rows.push(json!({
                    "projectId": project_id,
                    "time": now_iso,
                    "name": k,
                    "value": num,
                    "attributes": attrs,
                    "source": "mqtt",
                }));
            }
        }
        return rows;
    }

    Vec::new()
}

// ============================================================================
// 4. Cloud Streams (AWS Firehose, GCP Pub/Sub, Azure Event Hubs, Vercel)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FirehoseEnvelope {
    #[serde(default)]
    request_id: String,
    timestamp: Option<i64>,
    records: Vec<FirehoseRecord>,
}

#[derive(Debug, Deserialize)]
struct FirehoseRecord {
    data: String,
}

/// Node's per-connection Firehose RPM ceiling (`CLOUD_STREAM_REQUESTS_PER_MINUTE`).
pub const CLOUD_STREAM_REQUESTS_PER_MINUTE: u64 = 600;
/// Node's per-connection GCP Pub/Sub RPM ceiling (`CLOUD_STREAM_PUBSUB_REQUESTS_PER_MINUTE`).
pub const CLOUD_STREAM_PUBSUB_REQUESTS_PER_MINUTE: u64 = 12_000;

/// Node's refusal of a delivery whose key is no live key of an AWS
/// connection (`WRONG_STREAM_KEY_MESSAGE`).
pub const WRONG_STREAM_KEY_MESSAGE: &str = "This is not the connection's stream key. In OneUptime, open Cloud > Connect, choose Stream metrics and logs on the connection, make a new key and run the command again.";
/// Node's refusal of a stream whose connection is switched off
/// (`STREAM_CONNECTION_OFF_MESSAGE`).
pub const STREAM_CONNECTION_OFF_MESSAGE: &str = "The OneUptime cloud connection this stream belongs to is turned off. Turn it on under Cloud > Connect.";
/// Node's refusal when the project's plan does not include telemetry (`STREAM_NOT_ALLOWED_MESSAGE`).
pub const STREAM_NOT_ALLOWED_MESSAGE: &str =
    "This OneUptime project's plan does not include telemetry.";
/// Node's refusal when the project is blocked (`STREAM_PROJECT_BLOCKED_MESSAGE`).
pub const STREAM_PROJECT_BLOCKED_MESSAGE: &str =
    "This OneUptime project is blocked, and takes no telemetry until it is unblocked.";
/// Node's refusal when a Firehose connection exceeds its RPM limit (`STREAM_THROTTLED_MESSAGE`).
pub const STREAM_THROTTLED_MESSAGE: &str =
    "This connection's streams sent more deliveries this minute than OneUptime takes. Firehose sends this batch again shortly.";
/// Node's answer to a delivery that failed: Firehose sends it again.
pub const FIREHOSE_NOT_TAKEN_MESSAGE: &str =
    "OneUptime could not take this delivery. Firehose sends it again.";
/// Node's refusal of a push whose token holds no live key of a GCP
/// connection (`PUBSUB_WRONG_KEY_MESSAGE`).
pub const PUBSUB_WRONG_KEY_MESSAGE: &str = "This push's token does not hold a stream key of this OneUptime. Make a new key under Cloud > Connect and run the command again.";
/// Node's refusal when a GCP Pub/Sub OIDC token fails Google verification or email mismatch
/// (`WRONG_STREAM_TOKEN_MESSAGE`).
pub const WRONG_STREAM_TOKEN_MESSAGE: &str = "This push's token is not one Google signed for the connection's push service account. In OneUptime, open Cloud > Connect, choose Stream logs on the connection, make a new key and run the command again.";
/// Node's retryable refusal when Google's OIDC signing keys cannot be fetched.
pub const PUBSUB_OIDC_UNAVAILABLE_MESSAGE: &str =
    "OneUptime could not read Google's signing keys right now. Pub/Sub pushes this again.";
/// Node's refusal when a Pub/Sub connection exceeds its RPM limit (`PUBSUB_THROTTLED_MESSAGE`).
pub const PUBSUB_THROTTLED_MESSAGE: &str =
    "This connection's log sinks sent more pushes this minute than OneUptime takes. Pub/Sub pushes this again shortly.";
/// Node's refusal for compressed Pub/Sub pushes (`PUBSUB_UNSUPPORTED_ENCODING_MESSAGE`).
pub const PUBSUB_UNSUPPORTED_ENCODING_MESSAGE: &str =
    "Pub/Sub pushes are not compressed: send this endpoint Pub/Sub's pushes only.";
/// Node's answer to a push that failed: Pub/Sub pushes it again.
pub const PUBSUB_NOT_TAKEN_MESSAGE: &str =
    "OneUptime could not take this push. Pub/Sub pushes it again.";

/// A Pub/Sub push answer, in Node's exact envelope (`sendPubSubResponse`):
/// `Cache-Control: no-store, no-transform` and `{ "error": ... }`.
fn pubsub_answer(status: StatusCode, error: &str) -> Response {
    let mut resp = (status, Json(json!({ "error": error }))).into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-transform"),
    );
    resp
}

fn pubsub_answer_with_retry_after(
    status: StatusCode,
    error: &str,
    retry_after_seconds: u64,
) -> Response {
    let mut resp = pubsub_answer(status, error);
    resp.headers_mut().insert(
        header::RETRY_AFTER,
        HeaderValue::from(retry_after_seconds.max(1)),
    );
    resp
}

fn pubsub_no_content() -> Response {
    let mut resp = StatusCode::NO_CONTENT.into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-transform"),
    );
    resp
}

fn firehose_response(
    status: StatusCode,
    request_id: &str,
    error_message: Option<&str>,
) -> Response {
    let ts = Utc::now().timestamp_millis();
    let body = match error_message {
        Some(msg) => json!({
            "requestId": request_id,
            "timestamp": ts,
            "errorMessage": msg,
        }),
        None => json!({
            "requestId": request_id,
            "timestamp": ts,
        }),
    };
    (status, Json(body)).into_response()
}

fn firehose_response_with_retry_after(
    status: StatusCode,
    request_id: &str,
    error_message: &str,
    retry_after_seconds: u64,
) -> Response {
    let mut resp = firehose_response(status, request_id, Some(error_message));
    resp.headers_mut().insert(
        header::RETRY_AFTER,
        HeaderValue::from(retry_after_seconds.max(1)),
    );
    resp
}

fn parse_aws_source_arn(arn: &str) -> (String, String) {
    // arn:aws:firehose:<region>:<account-id>:deliverystream/<name>
    let parts: Vec<&str> = arn.trim().split(':').collect();
    if parts.len() >= 5 && parts[0] == "arn" {
        (parts[4].to_string(), parts[3].to_string())
    } else {
        (String::new(), String::new())
    }
}

fn read_gcp_subscription_project(subscription: Option<&str>) -> String {
    let Some(sub) = subscription else {
        return String::new();
    };
    let mut parts = sub.split('/');
    if parts.next() == Some("projects") {
        parts.next().unwrap_or("").trim().to_string()
    } else {
        String::new()
    }
}

async fn firehose_metrics_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle_firehose(state, headers, body, true).await
}

async fn firehose_logs_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle_firehose(state, headers, body, false).await
}

async fn handle_firehose(
    state: TelemetryState,
    headers: HeaderMap,
    body: Bytes,
    is_metrics: bool,
) -> Response {
    let hdr_request_id = header_str(&headers, "x-amz-firehose-request-id")
        .unwrap_or("")
        .trim()
        .to_string();

    if state.shedding.is_ingestion_disabled() {
        return firehose_response(StatusCode::OK, &hdr_request_id, None);
    }

    // 1. Authenticate stream key (`CloudStreamAuthenticator`).
    let access_key = header_str(&headers, "x-amz-firehose-access-key")
        .unwrap_or("")
        .trim();
    let conn = match state.key_store.lookup_cloud_stream("aws", access_key).await {
        Ok(CloudStreamLookup::Found(conn)) => conn,
        Ok(CloudStreamLookup::WrongKeyForConnection(conn_id)) => {
            state
                .key_store
                .note_cloud_stream_refusal(&conn_id, CloudStreamRefusalReason::WrongKey);
            return firehose_response(
                StatusCode::UNAUTHORIZED,
                &hdr_request_id,
                Some(WRONG_STREAM_KEY_MESSAGE),
            );
        }
        Ok(CloudStreamLookup::NotFound) => {
            return firehose_response(
                StatusCode::UNAUTHORIZED,
                &hdr_request_id,
                Some(WRONG_STREAM_KEY_MESSAGE),
            );
        }
        Err(_) => {
            return firehose_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &hdr_request_id,
                Some(FIREHOSE_NOT_TAKEN_MESSAGE),
            );
        }
    };
    if !conn.enabled {
        state
            .key_store
            .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::Disabled);
        return firehose_response(
            StatusCode::FORBIDDEN,
            &hdr_request_id,
            Some(STREAM_CONNECTION_OFF_MESSAGE),
        );
    }

    // 2. Project plan check (`isTelemetryAllowed`).
    match state
        .key_store
        .is_project_telemetry_allowed(&conn.project_id)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::NotAllowed,
            );
            return firehose_response(
                StatusCode::FORBIDDEN,
                &hdr_request_id,
                Some(STREAM_NOT_ALLOWED_MESSAGE),
            );
        }
        Err(_) => {
            return firehose_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &hdr_request_id,
                Some(FIREHOSE_NOT_TAKEN_MESSAGE),
            );
        }
    }

    // 3. Project admission: blocked (403) and pay-as-you-go billing (402).
    if let Err(err) = state.key_store.admit_project(&conn.project_id).await {
        match err {
            IngestionKeyError::ProjectBlocked(_) => {
                state.key_store.note_cloud_stream_refusal(
                    &conn.connection_id,
                    CloudStreamRefusalReason::NotAllowed,
                );
                return firehose_response(
                    StatusCode::FORBIDDEN,
                    &hdr_request_id,
                    Some(STREAM_PROJECT_BLOCKED_MESSAGE),
                );
            }
            IngestionKeyError::PaymentRequired(msg) => {
                state.key_store.note_cloud_stream_refusal(
                    &conn.connection_id,
                    CloudStreamRefusalReason::NotAllowed,
                );
                return firehose_response(
                    StatusCode::PAYMENT_REQUIRED,
                    &hdr_request_id,
                    Some(&msg),
                );
            }
            IngestionKeyError::Unavailable(_) => {
                return firehose_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &hdr_request_id,
                    Some(FIREHOSE_NOT_TAKEN_MESSAGE),
                );
            }
        }
    }

    // 4. Ensure the connection's owning telemetry service exists (`ensureService`).
    let service_name = match state
        .key_store
        .ensure_cloud_stream_service(&conn.connection_id)
        .await
    {
        Ok(Some(name)) => name,
        Ok(None) | Err(_) => {
            return firehose_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &hdr_request_id,
                Some(FIREHOSE_NOT_TAKEN_MESSAGE),
            );
        }
    };

    // 5. Per-connection rate limit (`CLOUD_STREAM_REQUESTS_PER_MINUTE`).
    let limiter = state.key_store.rate_limiter();
    if let RpmDecision::RateLimited {
        retry_after_seconds,
        first_in_window,
    } = limiter
        .consume(&conn.connection_id, CLOUD_STREAM_REQUESTS_PER_MINUTE)
        .await
    {
        if first_in_window {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::Throttled,
            );
        }
        return firehose_response_with_retry_after(
            StatusCode::TOO_MANY_REQUESTS,
            &hdr_request_id,
            STREAM_THROTTLED_MESSAGE,
            retry_after_seconds,
        );
    }

    // 6. Project / global queue shedding (`TelemetryIngestShedding`) before reading body.
    let signal = if is_metrics {
        IngestSignal::Metrics
    } else {
        IngestSignal::Logs
    };
    if let Some((retry_after, message)) = state.shedding.check_shed_for(&conn.project_id, signal) {
        return firehose_response_with_retry_after(
            StatusCode::TOO_MANY_REQUESTS,
            &hdr_request_id,
            &message,
            retry_after,
        );
    }

    let decoded_wire = match decode_http_body(
        &headers,
        &body,
        FIREHOSE_MAX_WIRE_BYTES,
        FIREHOSE_MAX_DECODED_BYTES,
        false,
    ) {
        Ok(b) => b,
        Err(WireCodecError::TooLarge { .. }) => {
            state
                .key_store
                .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::TooLarge);
            return firehose_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                &hdr_request_id,
                Some("Firehose delivery exceeds 4 MiB wire or 32 MiB decoded ceiling."),
            );
        }
        Err(err) => {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::Malformed,
            );
            return firehose_response(
                StatusCode::BAD_REQUEST,
                &hdr_request_id,
                Some(&err.to_string()),
            );
        }
    };

    let envelope: FirehoseEnvelope = match serde_json::from_slice(&decoded_wire) {
        Ok(env) => env,
        Err(_) => {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::Malformed,
            );
            return firehose_response(
                StatusCode::BAD_REQUEST,
                &hdr_request_id,
                Some("Invalid Firehose JSON envelope."),
            );
        }
    };

    let request_id = if !envelope.request_id.trim().is_empty() {
        envelope.request_id.clone()
    } else {
        hdr_request_id
    };

    let dedup_key = format!("{}:{request_id}", conn.connection_id);
    if !request_id.is_empty()
        && state
            .claim_dedup(DedupNamespace::Firehose, &dedup_key)
            .await
            == DedupClaimOutcome::Duplicate
    {
        return firehose_response(StatusCode::OK, &request_id, None);
    }

    let (arn_account_id, arn_region) = header_str(&headers, "x-amz-firehose-source-arn")
        .map(parse_aws_source_arn)
        .unwrap_or_default();
    let mut seen_account_id = arn_account_id;
    let seen_region = arn_region;
    let mut seen_namespaces: Vec<String> = Vec::new();
    let mut seen_log_groups: Vec<String> = Vec::new();

    let mut total_decoded: usize = 0;
    let mut metric_rows = Vec::new();
    let mut log_rows = Vec::new();
    let now_iso = Utc::now().to_rfc3339();

    for rec in &envelope.records {
        let Ok(raw_rec) = BASE64_STD.decode(rec.data.trim()) else {
            state
                .release_dedup(DedupNamespace::Firehose, &dedup_key)
                .await;
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::Malformed,
            );
            return firehose_response(
                StatusCode::BAD_REQUEST,
                &request_id,
                Some("Invalid base64 record payload."),
            );
        };
        let rec_bytes = if is_gzip_magic(&raw_rec) {
            match gunzip_bounded(&raw_rec, FIREHOSE_MAX_RECORD_BYTES) {
                Ok(b) => b,
                Err(WireCodecError::TooLarge { .. }) => {
                    state
                        .release_dedup(DedupNamespace::Firehose, &dedup_key)
                        .await;
                    state.key_store.note_cloud_stream_refusal(
                        &conn.connection_id,
                        CloudStreamRefusalReason::TooLarge,
                    );
                    return firehose_response(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        &request_id,
                        Some("Firehose record exceeds 8 MiB decoded limit."),
                    );
                }
                Err(_) => {
                    state
                        .release_dedup(DedupNamespace::Firehose, &dedup_key)
                        .await;
                    state.key_store.note_cloud_stream_refusal(
                        &conn.connection_id,
                        CloudStreamRefusalReason::Malformed,
                    );
                    return firehose_response(
                        StatusCode::BAD_REQUEST,
                        &request_id,
                        Some("Corrupt gzip record payload."),
                    );
                }
            }
        } else {
            if raw_rec.len() > FIREHOSE_MAX_RECORD_BYTES {
                state
                    .release_dedup(DedupNamespace::Firehose, &dedup_key)
                    .await;
                state.key_store.note_cloud_stream_refusal(
                    &conn.connection_id,
                    CloudStreamRefusalReason::TooLarge,
                );
                return firehose_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    &request_id,
                    Some("Firehose record exceeds 8 MiB decoded limit."),
                );
            }
            raw_rec
        };

        total_decoded = total_decoded.saturating_add(rec_bytes.len());
        if total_decoded > FIREHOSE_MAX_DECODED_BYTES {
            state
                .release_dedup(DedupNamespace::Firehose, &dedup_key)
                .await;
            state
                .key_store
                .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::TooLarge);
            return firehose_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                &request_id,
                Some("Firehose batch exceeds 32 MiB total decoded limit."),
            );
        }

        let text = String::from_utf8_lossy(&rec_bytes);
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if let Ok(val) = serde_json::from_str::<Value>(line) {
                if seen_account_id.is_empty() {
                    if let Some(acct) = val
                        .get("owner")
                        .or_else(|| val.get("account_id"))
                        .and_then(Value::as_str)
                    {
                        seen_account_id = acct.trim().to_string();
                    }
                }
                if let Some(events) = val.get("logEvents").and_then(Value::as_array) {
                    let log_group = val.get("logGroup").and_then(Value::as_str).unwrap_or("");
                    if !log_group.is_empty() && !seen_log_groups.iter().any(|g| g == log_group) {
                        seen_log_groups.push(log_group.to_string());
                    }
                    for ev in events {
                        let msg = ev.get("message").and_then(Value::as_str).unwrap_or("");
                        log_rows.push(json!({
                            "projectId": conn.project_id,
                            "serviceName": service_name,
                            "time": now_iso,
                            "observedTime": now_iso,
                            "severityText": "INFO",
                            "severityNumber": 9,
                            "body": msg,
                            "attributes": { "aws.log_group": log_group },
                            "source": "aws-firehose",
                        }));
                    }
                } else if is_metrics {
                    if let Some(ns) = val.get("namespace").and_then(Value::as_str) {
                        if !ns.is_empty() && !seen_namespaces.iter().any(|n| n == ns) {
                            seen_namespaces.push(ns.to_string());
                        }
                    }
                    let name = val
                        .get("metric_name")
                        .or_else(|| val.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("aws_metric");
                    let value = val
                        .get("value")
                        .and_then(|v| v.as_f64().or_else(|| v.get("sum").and_then(Value::as_f64)))
                        .unwrap_or(0.0);
                    metric_rows.push(json!({
                        "projectId": conn.project_id,
                        "serviceName": service_name,
                        "time": now_iso,
                        "name": name,
                        "value": value,
                        "attributes": { "cloud.provider": "aws" },
                        "source": "aws-firehose",
                    }));
                } else {
                    let mut row = fluent_record_to_log_row(&conn.project_id, val, &now_iso);
                    row["serviceName"] = json!(service_name);
                    log_rows.push(row);
                }
            } else if !is_metrics {
                log_rows.push(json!({
                    "projectId": conn.project_id,
                    "serviceName": service_name,
                    "time": now_iso,
                    "observedTime": now_iso,
                    "severityText": "INFO",
                    "severityNumber": 9,
                    "body": line,
                    "attributes": { "cloud.provider": "aws" },
                    "source": "aws-firehose",
                }));
            }
        }
    }

    if !metric_rows.is_empty() {
        if let Err(err) =
            write_ch_rows(state.ingest_buffer.as_ref(), "MetricItemV3", &metric_rows).await
        {
            state
                .release_dedup(DedupNamespace::Firehose, &dedup_key)
                .await;
            return firehose_response(
                StatusCode::SERVICE_UNAVAILABLE,
                &request_id,
                Some(&err.to_string()),
            );
        }
    }
    if !log_rows.is_empty() {
        if let Err(err) = write_ch_rows(state.ingest_buffer.as_ref(), "LogItemV3", &log_rows).await
        {
            state
                .release_dedup(DedupNamespace::Firehose, &dedup_key)
                .await;
            return firehose_response(
                StatusCode::SERVICE_UNAVAILABLE,
                &request_id,
                Some(&err.to_string()),
            );
        }
    }

    let sightings = if !seen_account_id.is_empty() {
        vec![CloudStreamSighting {
            account_id: seen_account_id,
            region: seen_region,
            namespaces: seen_namespaces,
            log_groups: seen_log_groups,
            template_version: None,
            every_metric: None,
        }]
    } else {
        Vec::new()
    };
    state
        .key_store
        .note_cloud_stream_delivery(&conn.connection_id, sightings);

    let _ = envelope.timestamp;
    firehose_response(StatusCode::OK, &request_id, None)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PubSubEnvelope {
    message: PubSubMessage,
    #[serde(default)]
    subscription: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PubSubMessage {
    #[serde(default)]
    data: String,
    #[serde(default, alias = "message_id")]
    message_id: String,
    #[serde(default)]
    attributes: HashMap<String, String>,
}

async fn gcp_pubsub_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if state.shedding.is_ingestion_disabled() {
        return pubsub_no_content();
    }

    // 1. Key BEFORE token verification (matches Node's GcpPubSubIngestService):
    // read unverified `aud` from the Bearer JWT and check the stream key first,
    // so unknown/wrong keys never trigger RSA signature or JWKS fetches.
    let Some(token) = extract_bearer_token(&headers) else {
        return pubsub_answer(StatusCode::UNAUTHORIZED, PUBSUB_WRONG_KEY_MESSAGE);
    };
    let Some(audience) = state.gcp_oidc.peek_audience(&token) else {
        return pubsub_answer(StatusCode::UNAUTHORIZED, PUBSUB_WRONG_KEY_MESSAGE);
    };
    let audience = audience.trim().to_string();
    if audience.is_empty() {
        return pubsub_answer(StatusCode::UNAUTHORIZED, PUBSUB_WRONG_KEY_MESSAGE);
    }

    let conn = match state.key_store.lookup_cloud_stream("gcp", &audience).await {
        Ok(CloudStreamLookup::Found(conn)) => conn,
        Ok(CloudStreamLookup::WrongKeyForConnection(conn_id)) => {
            state
                .key_store
                .note_cloud_stream_refusal(&conn_id, CloudStreamRefusalReason::WrongKey);
            return pubsub_answer(StatusCode::UNAUTHORIZED, PUBSUB_WRONG_KEY_MESSAGE);
        }
        Ok(CloudStreamLookup::NotFound) => {
            return pubsub_answer(StatusCode::UNAUTHORIZED, PUBSUB_WRONG_KEY_MESSAGE);
        }
        Err(_) => {
            return pubsub_answer(StatusCode::INTERNAL_SERVER_ERROR, PUBSUB_NOT_TAKEN_MESSAGE);
        }
    };

    // 2. Cryptographically verify the OIDC token against Google's signing keys.
    let claims = match state.gcp_oidc.verify_for_stream(&token).await {
        Ok(c) => c,
        Err(OidcVerifyError::Unavailable(_)) => {
            return pubsub_answer_with_retry_after(
                StatusCode::SERVICE_UNAVAILABLE,
                PUBSUB_OIDC_UNAVAILABLE_MESSAGE,
                10,
            );
        }
        Err(OidcVerifyError::Invalid(_)) => {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::WrongToken,
            );
            return pubsub_answer(StatusCode::UNAUTHORIZED, WRONG_STREAM_TOKEN_MESSAGE);
        }
    };
    if claims.audience.trim() != audience {
        state
            .key_store
            .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::WrongToken);
        return pubsub_answer(StatusCode::UNAUTHORIZED, WRONG_STREAM_TOKEN_MESSAGE);
    }
    if let Some(ref expected_sa) = conn.expected_service_account {
        if !expected_sa.eq_ignore_ascii_case(claims.email.trim()) {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::WrongToken,
            );
            return pubsub_answer(StatusCode::UNAUTHORIZED, WRONG_STREAM_TOKEN_MESSAGE);
        }
    }

    // 3. Connection enabled check.
    if !conn.enabled {
        state
            .key_store
            .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::Disabled);
        return pubsub_answer(StatusCode::FORBIDDEN, STREAM_CONNECTION_OFF_MESSAGE);
    }

    // 4. Project plan check (`isTelemetryAllowed`).
    match state
        .key_store
        .is_project_telemetry_allowed(&conn.project_id)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::NotAllowed,
            );
            return pubsub_answer(StatusCode::FORBIDDEN, STREAM_NOT_ALLOWED_MESSAGE);
        }
        Err(_) => {
            return pubsub_answer(StatusCode::INTERNAL_SERVER_ERROR, PUBSUB_NOT_TAKEN_MESSAGE);
        }
    }

    // 5. Project admission: blocked (403) and pay-as-you-go billing (402).
    if let Err(err) = state.key_store.admit_project(&conn.project_id).await {
        match err {
            IngestionKeyError::ProjectBlocked(_) => {
                state.key_store.note_cloud_stream_refusal(
                    &conn.connection_id,
                    CloudStreamRefusalReason::NotAllowed,
                );
                return pubsub_answer(StatusCode::FORBIDDEN, STREAM_PROJECT_BLOCKED_MESSAGE);
            }
            IngestionKeyError::PaymentRequired(msg) => {
                state.key_store.note_cloud_stream_refusal(
                    &conn.connection_id,
                    CloudStreamRefusalReason::NotAllowed,
                );
                return pubsub_answer(StatusCode::PAYMENT_REQUIRED, &msg);
            }
            IngestionKeyError::Unavailable(_) => {
                return pubsub_answer(StatusCode::INTERNAL_SERVER_ERROR, PUBSUB_NOT_TAKEN_MESSAGE);
            }
        }
    }

    // 6. Ensure owning telemetry service exists (`ensureService`).
    let service_name = match state
        .key_store
        .ensure_cloud_stream_service(&conn.connection_id)
        .await
    {
        Ok(Some(name)) => name,
        Ok(None) | Err(_) => {
            return pubsub_answer(StatusCode::INTERNAL_SERVER_ERROR, PUBSUB_NOT_TAKEN_MESSAGE);
        }
    };

    // 7. Per-connection rate limit (`CLOUD_STREAM_PUBSUB_REQUESTS_PER_MINUTE`).
    let limiter = state.key_store.rate_limiter();
    if let RpmDecision::RateLimited {
        retry_after_seconds,
        first_in_window,
    } = limiter
        .consume(&conn.connection_id, CLOUD_STREAM_PUBSUB_REQUESTS_PER_MINUTE)
        .await
    {
        if first_in_window {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::Throttled,
            );
        }
        return pubsub_answer_with_retry_after(
            StatusCode::TOO_MANY_REQUESTS,
            PUBSUB_THROTTLED_MESSAGE,
            retry_after_seconds,
        );
    }

    // 8. Project / global queue shedding (`TelemetryIngestShedding`).
    if let Some((retry_after, message)) = state
        .shedding
        .check_shed_for(&conn.project_id, IngestSignal::Logs)
    {
        return pubsub_answer_with_retry_after(
            StatusCode::TOO_MANY_REQUESTS,
            &message,
            retry_after,
        );
    }

    // 9. Content-Encoding check (Pub/Sub pushes are never compressed).
    let encoding = header_str(&headers, "content-encoding")
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !encoding.is_empty() && encoding != "identity" {
        return pubsub_answer(StatusCode::BAD_REQUEST, PUBSUB_UNSUPPORTED_ENCODING_MESSAGE);
    }

    if body.len() > PUBSUB_MAX_WIRE_BYTES {
        state
            .key_store
            .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::TooLarge);
        return pubsub_answer(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Pub/Sub push exceeds 1 MiB wire limit.",
        );
    }

    let envelope: PubSubEnvelope = match serde_json::from_slice(&body) {
        Ok(e) => e,
        Err(_) => {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::Malformed,
            );
            return pubsub_answer(StatusCode::BAD_REQUEST, "Malformed Pub/Sub push JSON.");
        }
    };
    if envelope.message.message_id.trim().is_empty() {
        state
            .key_store
            .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::Malformed);
        return pubsub_answer(StatusCode::BAD_REQUEST, "Pub/Sub messageId is required.");
    }

    let decoded_data = match BASE64_STD.decode(envelope.message.data.trim()) {
        Ok(d) => d,
        Err(_) => {
            state.key_store.note_cloud_stream_refusal(
                &conn.connection_id,
                CloudStreamRefusalReason::Malformed,
            );
            return pubsub_answer(
                StatusCode::BAD_REQUEST,
                "Pub/Sub message.data is not valid base64.",
            );
        }
    };
    if decoded_data.len() > PUBSUB_MAX_DATA_BYTES {
        state
            .key_store
            .note_cloud_stream_refusal(&conn.connection_id, CloudStreamRefusalReason::TooLarge);
        return pubsub_answer(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Pub/Sub message.data exceeds 512 KiB limit.",
        );
    }

    let dedup_key = format!("{}:{}", conn.connection_id, envelope.message.message_id);
    if state.claim_dedup(DedupNamespace::PubSub, &dedup_key).await == DedupClaimOutcome::Duplicate {
        return pubsub_no_content();
    }

    let now_iso = Utc::now().to_rfc3339();
    let mut attrs = envelope.message.attributes.clone();
    attrs.insert("cloud.provider".to_string(), "gcp".to_string());
    let sub_project = read_gcp_subscription_project(envelope.subscription.as_deref());
    if let Some(sub) = envelope.subscription {
        attrs.insert("gcp.pubsub.subscription".to_string(), sub);
    }

    let mut gcp_project = sub_project;
    let mut gcp_region = String::new();
    let mut gcp_log_id = String::new();

    let row = match serde_json::from_slice::<Value>(&decoded_data) {
        Ok(Value::Object(obj)) => {
            let sev = obj
                .get("severity")
                .and_then(Value::as_str)
                .unwrap_or("INFO")
                .to_ascii_uppercase();
            if let Some(log_name) = obj.get("logName").and_then(Value::as_str) {
                attrs.insert("gcp.log_name".to_string(), log_name.to_string());
                if let Some((_, id)) = log_name.rsplit_once("/logs/") {
                    gcp_log_id = id.to_string();
                }
            }
            if let Some(insert_id) = obj.get("insertId").and_then(Value::as_str) {
                attrs.insert("gcp.insert_id".to_string(), insert_id.to_string());
            }
            if let Some(resource) = obj.get("resource").and_then(Value::as_object) {
                if let Some(rtype) = resource.get("type").and_then(Value::as_str) {
                    attrs.insert("gcp.resource.type".to_string(), rtype.to_string());
                }
                if let Some(labels) = resource.get("labels").and_then(Value::as_object) {
                    if let Some(pid) = labels.get("project_id").and_then(Value::as_str) {
                        if !pid.trim().is_empty() {
                            gcp_project = pid.trim().to_string();
                        }
                    }
                    if let Some(loc) = labels
                        .get("location")
                        .or_else(|| labels.get("region"))
                        .or_else(|| labels.get("zone"))
                        .and_then(Value::as_str)
                    {
                        gcp_region = loc.trim().to_string();
                    }
                }
            }
            let text_payload = obj
                .get("textPayload")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .or_else(|| obj.get("jsonPayload").map(ToString::to_string))
                .or_else(|| obj.get("protoPayload").map(ToString::to_string))
                .unwrap_or_else(|| Value::Object(obj.clone()).to_string());
            let time = obj
                .get("timestamp")
                .or_else(|| obj.get("receiveTimestamp"))
                .and_then(Value::as_str)
                .unwrap_or(&now_iso)
                .to_string();
            json!({
                "projectId": conn.project_id,
                "serviceName": service_name,
                "time": time,
                "observedTime": now_iso,
                "severityText": sev,
                "severityNumber": severity_number_from_text(&sev),
                "body": text_payload,
                "attributes": attrs,
                "source": "gcp-pubsub",
            })
        }
        _ => json!({
            "projectId": conn.project_id,
            "serviceName": service_name,
            "time": now_iso,
            "observedTime": now_iso,
            "severityText": "INFO",
            "severityNumber": 9,
            "body": String::from_utf8_lossy(&decoded_data).into_owned(),
            "attributes": attrs,
            "source": "gcp-pubsub",
        }),
    };

    if write_ch_rows(state.ingest_buffer.as_ref(), "LogItemV3", &[row])
        .await
        .is_err()
    {
        state
            .release_dedup(DedupNamespace::PubSub, &dedup_key)
            .await;
        return pubsub_answer_with_retry_after(
            StatusCode::SERVICE_UNAVAILABLE,
            "Ingest buffer busy.",
            5,
        );
    }

    let sightings = if !gcp_project.is_empty() {
        vec![CloudStreamSighting {
            account_id: gcp_project,
            region: gcp_region,
            namespaces: Vec::new(),
            log_groups: if gcp_log_id.is_empty() {
                Vec::new()
            } else {
                vec![gcp_log_id]
            },
            template_version: None,
            every_metric: None,
        }]
    } else {
        Vec::new()
    };
    state
        .key_store
        .note_cloud_stream_delivery(&conn.connection_id, sightings);

    pubsub_no_content()
}

/// Summary of records processed by `AzureEventHubsProcessor`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AzureEventHubsBatchSummary {
    /// Count of normalized `LogItemV3` rows written.
    pub logs_written: usize,
    /// Count of normalized `MetricItemV3` rows written.
    pub metrics_written: usize,
}

/// Normalizes Azure Diagnostics and Azure Monitor metric/log JSON records from
/// Event Hubs into `LogItemV3` and `MetricItemV3` rows.
#[derive(Clone)]
pub struct AzureEventHubsProcessor {
    buffer: Arc<dyn IngestBuffer>,
}

impl std::fmt::Debug for AzureEventHubsProcessor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AzureEventHubsProcessor")
            .field("buffered_bytes", &self.buffer.buffered_bytes())
            .finish()
    }
}

/// Error returned by [`AzureEventHubsProcessor::process_records_admitted`].
#[derive(Debug, thiserror::Error)]
pub enum AzureEventHubsIngestError {
    /// Project plan does not include telemetry.
    #[error("{STREAM_NOT_ALLOWED_MESSAGE}")]
    PlanNotAllowed,
    /// Project blocked, unpaid (PAYG), or admission store unavailable.
    #[error(transparent)]
    Admission(#[from] IngestionKeyError),
    /// Buffer / codec write failure.
    #[error(transparent)]
    Wire(#[from] WireCodecError),
}

impl AzureEventHubsProcessor {
    /// Creates an `AzureEventHubsProcessor` writing to `buffer`.
    pub fn new(buffer: Arc<dyn IngestBuffer>) -> Self {
        Self { buffer }
    }

    /// Checks project plan & admission (blocked/pay-as-you-go) before processing Event Hubs records.
    pub async fn process_records_admitted(
        &self,
        key_store: &dyn TelemetryKeyStore,
        project_id: &str,
        raw_events: &[&[u8]],
    ) -> Result<AzureEventHubsBatchSummary, AzureEventHubsIngestError> {
        if !key_store.is_project_telemetry_allowed(project_id).await? {
            return Err(AzureEventHubsIngestError::PlanNotAllowed);
        }
        key_store.admit_project(project_id).await?;
        Ok(self.process_records(project_id, raw_events).await?)
    }

    /// Processes a batch of raw Event Hubs event payloads for `project_id`.
    pub async fn process_records(
        &self,
        project_id: &str,
        raw_events: &[&[u8]],
    ) -> Result<AzureEventHubsBatchSummary, WireCodecError> {
        let now_iso = Utc::now().to_rfc3339();
        let mut logs = Vec::new();
        let mut metrics = Vec::new();

        for raw in raw_events {
            let Ok(parsed) = serde_json::from_slice::<Value>(raw) else {
                continue;
            };
            let items: Vec<Value> =
                if let Some(arr) = parsed.get("records").and_then(Value::as_array) {
                    arr.clone()
                } else if let Value::Array(arr) = parsed {
                    arr
                } else {
                    vec![parsed]
                };

            for item in items {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let time = obj
                    .get("time")
                    .and_then(Value::as_str)
                    .unwrap_or(&now_iso)
                    .to_string();
                let resource_id = obj
                    .get("resourceId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();

                if let Some(metric_name) = obj.get("metricName").and_then(Value::as_str) {
                    let val = obj
                        .get("average")
                        .or_else(|| obj.get("total"))
                        .or_else(|| obj.get("maximum"))
                        .or_else(|| obj.get("minimum"))
                        .or_else(|| obj.get("count"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    metrics.push(json!({
                        "projectId": project_id,
                        "time": time,
                        "name": metric_name,
                        "value": val,
                        "attributes": {
                            "cloud.provider": "azure",
                            "cloud.resource_id": resource_id,
                        },
                        "source": "azure-event-hubs",
                    }));
                } else {
                    let sev = obj
                        .get("level")
                        .and_then(Value::as_str)
                        .unwrap_or("INFO")
                        .to_ascii_uppercase();
                    let body = obj
                        .get("resultDescription")
                        .or_else(|| obj.get("operationName"))
                        .or_else(|| obj.get("category"))
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| item.to_string());
                    let mut attrs = Map::new();
                    attrs.insert("cloud.provider".to_string(), json!("azure"));
                    attrs.insert("cloud.resource_id".to_string(), json!(resource_id));
                    if let Some(cat) = obj.get("category").and_then(Value::as_str) {
                        attrs.insert("azure.category".to_string(), json!(cat));
                    }
                    if let Some(op) = obj.get("operationName").and_then(Value::as_str) {
                        attrs.insert("azure.operation_name".to_string(), json!(op));
                    }
                    logs.push(json!({
                        "projectId": project_id,
                        "time": time,
                        "observedTime": now_iso,
                        "severityText": sev,
                        "severityNumber": severity_number_from_text(&sev),
                        "body": body,
                        "attributes": attrs,
                        "source": "azure-event-hubs",
                    }));
                }
            }
        }

        write_ch_rows(self.buffer.as_ref(), "LogItemV3", &logs).await?;
        write_ch_rows(self.buffer.as_ref(), "MetricItemV3", &metrics).await?;
        Ok(AzureEventHubsBatchSummary {
            logs_written: logs.len(),
            metrics_written: metrics.len(),
        })
    }
}

async fn vercel_log_drain_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = read_oneuptime_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::VercelLogDrain,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy.project_id, IngestSignal::Logs)?;

    if body.len() > LARGE_BODY_LIMIT {
        return Err(map_wire_codec_error(WireCodecError::TooLarge {
            max_bytes: LARGE_BODY_LIMIT,
        }));
    }

    // Collect candidate signing secrets as Node's `VercelLogDrainIngestService.getSecrets`
    // does: `VERCEL_MARKETPLACE_CLIENT_SECRET`, optional per-key `vercel_webhook_secret`,
    // the request's `x-oneuptime-token` / `x-oneuptime-ingestion-key`, and `policy.secret_key`.
    let mut secrets: Vec<&str> = Vec::new();
    for candidate in [
        state.vercel_marketplace_client_secret.as_deref(),
        policy.vercel_webhook_secret.as_deref(),
        header_str(&headers, "x-oneuptime-token"),
        header_str(&headers, "x-oneuptime-ingestion-key"),
        Some(policy.secret_key.as_str()),
    ] {
        if let Some(s) = candidate.map(str::trim).filter(|s| !s.is_empty()) {
            if !secrets.contains(&s) {
                secrets.push(s);
            }
        }
    }

    let sig = header_str(&headers, "x-vercel-signature").unwrap_or("");
    let raw_signed = !sig.is_empty()
        && secrets
            .iter()
            .any(|secret| verify_hmac_sha1_hex(secret.as_bytes(), &body, sig));

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;

    let decoded_signed = raw_signed
        || (!sig.is_empty()
            && secrets
                .iter()
                .any(|secret| verify_hmac_sha1_hex(secret.as_bytes(), &decoded, sig)));

    if !decoded_signed {
        // 403, not 401: Vercel shows the drain as errored, with this
        // message, rather than retrying a delivery never to be taken.
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "The x-vercel-signature header does not match this delivery. For a drain you set up yourself, set its signing secret to the OneUptime ingestion key you send in x-oneuptime-token.",
        ));
    }

    let text = String::from_utf8_lossy(&decoded);
    let trimmed = text.trim();
    let entries: Vec<Value> = if trimmed.starts_with('[') {
        serde_json::from_str::<Vec<Value>>(trimmed).map_err(|_| {
            json_refusal(
                StatusCode::BAD_REQUEST,
                "Malformed Vercel JSON array payload.",
            )
        })?
    } else {
        let mut out = Vec::new();
        for line in trimmed.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let v: Value = serde_json::from_str(line).map_err(|_| {
                json_refusal(
                    StatusCode::BAD_REQUEST,
                    "Malformed Vercel NDJSON log entry.",
                )
            })?;
            out.push(v);
        }
        out
    };

    let now_iso = Utc::now().to_rfc3339();
    let rows: Vec<Value> = entries
        .into_iter()
        .map(|entry| {
            // The row is a JSON object, so this sets its source.
            let mut row = fluent_record_to_log_row(&policy.project_id, entry, &now_iso);
            row["source"] = json!("vercel");
            row
        })
        .collect();

    write_rows_http(state.ingest_buffer.as_ref(), "LogItemV3", &rows).await?;

    Ok((StatusCode::OK, Json(json!({ "ingested": rows.len() }))).into_response())
}

// ============================================================================
// 5. Pyroscope (`POST /pyroscope/ingest` & `/pyroscope/push.v1.PusherService/Push`)
// ============================================================================

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PyroscopeQuery {
    name: Option<String>,
    format: Option<String>,
    spy_name: Option<String>,
}

/// The key of a Pyroscope push: one of OneUptime's own headers, else the
/// `Authorization` header's (`mapAuthorizationToIngestToken`).
fn extract_pyroscope_token(headers: &HeaderMap) -> Option<String> {
    read_oneuptime_token(headers).or_else(|| pyroscope_authorization_key(headers))
}

/// The key in `Authorization` as Node's Pyroscope route reads it
/// (`extractIngestTokenFromAuthorizationHeader`): a Bearer token; of Basic
/// credentials the password or the user name, the first that is a UUID,
/// else the first that is given.
fn pyroscope_authorization_key(headers: &HeaderMap) -> Option<String> {
    // Node's `^(\S+)\s+(\S.*)$` on the trimmed value: a scheme, then
    // credentials, which the trim leaves ending in other than a space.
    let auth = header_str(headers, "authorization")?.trim();
    let (scheme, credentials) = auth.split_once(char::is_whitespace)?;
    let credentials = credentials.trim();
    match scheme.to_ascii_lowercase().as_str() {
        "bearer" => Some(credentials.to_string()),
        "basic" => {
            let decoded =
                String::from_utf8_lossy(&decode_base64_like_node(credentials)).into_owned();
            let candidates: Vec<&str> = match decoded.split_once(':') {
                Some((user, pass)) => vec![pass, user],
                None => vec![decoded.as_str()],
            }
            .into_iter()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .collect();
            candidates
                .iter()
                .find(|value| is_uuid(value))
                .or(candidates.first())
                .map(ToString::to_string)
        }
        _ => None,
    }
}

async fn pyroscope_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    Query(query): Query<PyroscopeQuery>,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = extract_pyroscope_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Pyroscope,
    )
    .await?;
    // Pyroscope's surface carries profiles (`SURFACE_SIGNALS`).
    check_project_signal_shed_429(&state.shedding, &policy.project_id, IngestSignal::Profiles)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;

    let content_type = header_str(&headers, "content-type").unwrap_or("");
    let raw_profile = if content_type
        .to_ascii_lowercase()
        .contains("multipart/form-data")
    {
        let mp = parse_multipart_form(content_type, &decoded, 4).map_err(map_wire_codec_error)?;
        mp.files
            .into_iter()
            .next()
            .map(|f| f.bytes)
            .ok_or_else(|| {
                json_refusal(
                    StatusCode::BAD_REQUEST,
                    "Multipart Pyroscope upload missing profile file.",
                )
            })?
    } else {
        decoded
    };

    let app_name = query
        .name
        .as_deref()
        .unwrap_or("unknown-service")
        .split('{')
        .next()
        .unwrap_or("unknown-service")
        .trim()
        .to_string();
    let format = query.format.as_deref().unwrap_or("");
    let spy = query.spy_name.as_deref().unwrap_or("pyroscope");

    let (profile_row, sample_rows) =
        parse_pyroscope_profile_bytes(&policy.project_id, &app_name, spy, format, &raw_profile)
            .map_err(|msg| json_refusal(StatusCode::BAD_REQUEST, msg))?;

    write_rows_http(
        state.ingest_buffer.as_ref(),
        "ProfileItemV3",
        &[profile_row],
    )
    .await?;
    write_rows_http(
        state.ingest_buffer.as_ref(),
        "ProfileSampleItemV3",
        &sample_rows,
    )
    .await?;

    Ok((
        StatusCode::OK,
        Json(json!({ "samples": sample_rows.len() })),
    )
        .into_response())
}

async fn pyroscope_push_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let content_type = header_str(&headers, "content-type")
        .unwrap_or("application/proto")
        .to_ascii_lowercase();
    let is_json = content_type.contains("json");

    if state.shedding.is_ingestion_disabled() {
        return Ok(pyroscope_push_ok(is_json));
    }

    let token = extract_pyroscope_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Pyroscope,
    )
    .await?;
    // Pyroscope's surface carries profiles (`SURFACE_SIGNALS`).
    check_project_signal_shed_429(&state.shedding, &policy.project_id, IngestSignal::Profiles)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;

    let series_profiles = if is_json {
        parse_pyroscope_push_json(&decoded)
    } else {
        parse_pyroscope_push_proto(&decoded)
    }
    .map_err(|msg| json_refusal(StatusCode::BAD_REQUEST, msg))?;

    let mut profile_rows = Vec::new();
    let mut sample_rows = Vec::new();
    for (svc_name, raw_profile) in series_profiles {
        if let Ok((p_row, mut s_rows)) = parse_pyroscope_profile_bytes(
            &policy.project_id,
            &svc_name,
            "pyroscope-push",
            "",
            &raw_profile,
        ) {
            profile_rows.push(p_row);
            sample_rows.append(&mut s_rows);
        }
    }

    write_rows_http(state.ingest_buffer.as_ref(), "ProfileItemV3", &profile_rows).await?;
    write_rows_http(
        state.ingest_buffer.as_ref(),
        "ProfileSampleItemV3",
        &sample_rows,
    )
    .await?;

    Ok(pyroscope_push_ok(is_json))
}

fn pyroscope_push_ok(is_json: bool) -> Response {
    if is_json {
        (StatusCode::OK, Json(json!({}))).into_response()
    } else {
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/proto")],
            Bytes::new(),
        )
            .into_response()
    }
}

fn parse_pyroscope_push_json(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let val: Value =
        serde_json::from_slice(bytes).map_err(|_| "invalid Connect JSON push".to_string())?;
    let mut out = Vec::new();
    if let Some(series) = val.get("series").and_then(Value::as_array) {
        for s in series {
            let mut svc = "unknown-service".to_string();
            if let Some(labels) = s.get("labels").and_then(Value::as_array) {
                for l in labels {
                    if l.get("name").and_then(Value::as_str) == Some("service_name") {
                        if let Some(v) = l.get("value").and_then(Value::as_str) {
                            svc = v.to_string();
                        }
                    }
                }
            }
            if let Some(samples) = s.get("samples").and_then(Value::as_array) {
                for samp in samples {
                    if let Some(b64) = samp.get("rawProfile").and_then(Value::as_str) {
                        if let Ok(raw) = BASE64_STD.decode(b64) {
                            out.push((svc.clone(), raw));
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Decodes Connect/Protobuf `push.v1.PushRequest` (`series` = field 1;
/// `RawProfileSeries`: `labels` = 1, `samples` = 2; `LabelPair`: `name` = 1, `value` = 2;
/// `RawSample`: `raw_profile` = 1).
fn parse_pyroscope_push_proto(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    parse_pyroscope_push_proto_wire(bytes).map_err(|e| e.to_string())
}

fn parse_pyroscope_push_proto_wire(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, WireCodecError> {
    let mut reader = ProtoReader::new(bytes);
    let mut out = Vec::new();
    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        if field == 1 && wt == 2 {
            let mut series = reader.read_submessage()?;
            let mut svc = "unknown-service".to_string();
            let mut raws = Vec::new();
            while series.has_remaining() {
                let (sf, swt) = series.read_tag()?;
                match (sf, swt) {
                    (1, 2) => {
                        let mut lbl = series.read_submessage()?;
                        let mut k = String::new();
                        let mut v = String::new();
                        while lbl.has_remaining() {
                            let (lf, lwt) = lbl.read_tag()?;
                            match (lf, lwt) {
                                (1, 2) => k = lbl.read_string()?,
                                (2, 2) => v = lbl.read_string()?,
                                _ => lbl.skip_field(lwt)?,
                            }
                        }
                        if k == "service_name" || k == "app_name" {
                            svc = v;
                        }
                    }
                    (2, 2) => {
                        let mut sample = series.read_submessage()?;
                        while sample.has_remaining() {
                            let (rf, rwt) = sample.read_tag()?;
                            if rf == 1 && rwt == 2 {
                                raws.push(sample.read_bytes()?.to_vec());
                            } else {
                                sample.skip_field(rwt)?;
                            }
                        }
                    }
                    _ => series.skip_field(swt)?,
                }
            }
            for raw in raws {
                out.push((svc.clone(), raw));
            }
        } else {
            reader.skip_field(wt)?;
        }
    }
    Ok(out)
}

fn parse_pyroscope_profile_bytes(
    project_id: &str,
    service_name: &str,
    spy: &str,
    format_hint: &str,
    raw: &[u8],
) -> Result<(Value, Vec<Value>), String> {
    if raw.is_empty() {
        return Err("Empty Pyroscope profile payload.".to_string());
    }
    let inflated = if is_gzip_magic(raw) {
        gunzip_bounded(raw, LARGE_BODY_LIMIT).map_err(|e| e.to_string())?
    } else {
        raw.to_vec()
    };

    let now_iso = Utc::now().to_rfc3339();
    let profile_id = uuid::Uuid::new_v4().to_string();

    // Folded stack format: `frameA;frameB 123`
    if format_hint.eq_ignore_ascii_case("folded") || looks_like_folded_stacks(&inflated) {
        let text = std::str::from_utf8(&inflated).map_err(|_| "invalid utf8 folded stack")?;
        let mut samples = Vec::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if let Some((stack, count_str)) = line.rsplit_once(' ') {
                if let Ok(val) = count_str.trim().parse::<i64>() {
                    let frames: Vec<&str> = stack.split(';').collect();
                    samples.push(json!({
                        "projectId": project_id,
                        "profileId": profile_id,
                        "time": now_iso,
                        "stacktrace": frames,
                        "value": val,
                    }));
                }
            }
        }
        if samples.is_empty() {
            return Err("Folded profile contained no valid stack samples.".to_string());
        }
        let profile_row = json!({
            "projectId": project_id,
            "profileId": profile_id,
            "time": now_iso,
            "serviceName": service_name,
            "profileType": spy,
            "sampleCount": samples.len(),
        });
        return Ok((profile_row, samples));
    }

    // Raw pprof protobuf: Profile { repeated Sample sample = 2; repeated string string_table = 6; }
    let (string_table, sample_values) = parse_pprof_wire(&inflated)
        .map_err(|_| "Payload is neither folded text nor valid pprof protobuf.".to_string())?;

    let samples: Vec<Value> = sample_values
        .into_iter()
        .map(|val| {
            json!({
                "projectId": project_id,
                "profileId": profile_id,
                "time": now_iso,
                "stacktrace": string_table.iter().filter(|s| !s.is_empty()).take(8).collect::<Vec<_>>(),
                "value": val,
            })
        })
        .collect();
    let profile_row = json!({
        "projectId": project_id,
        "profileId": profile_id,
        "time": now_iso,
        "serviceName": service_name,
        "profileType": spy,
        "sampleCount": samples.len(),
    });
    Ok((profile_row, samples))
}

fn parse_pprof_wire(inflated: &[u8]) -> Result<(Vec<String>, Vec<i64>), WireCodecError> {
    let mut reader = ProtoReader::new(inflated);
    let mut string_table = Vec::new();
    let mut sample_values: Vec<i64> = Vec::new();
    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        match (field, wt) {
            (2, 2) => {
                // pprof Sample { repeated uint64 location_id = 1; repeated int64 value = 2; }
                let mut samp = reader.read_submessage()?;
                let mut total_val = 0i64;
                while samp.has_remaining() {
                    let (sf, swt) = samp.read_tag()?;
                    if sf == 2 && swt == 0 {
                        total_val = total_val.saturating_add(samp.read_varint()? as i64);
                    } else if sf == 2 && swt == 2 {
                        let mut packed = samp.read_submessage()?;
                        while packed.has_remaining() {
                            total_val = total_val.saturating_add(packed.read_varint()? as i64);
                        }
                    } else {
                        samp.skip_field(swt)?;
                    }
                }
                sample_values.push(total_val);
            }
            (6, 2) => {
                string_table.push(reader.read_string()?);
            }
            _ => reader.skip_field(wt)?,
        }
    }
    Ok((string_table, sample_values))
}

fn looks_like_folded_stacks(bytes: &[u8]) -> bool {
    let Ok(s) = std::str::from_utf8(bytes) else {
        return false;
    };
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .is_some_and(|first| {
            first
                .rsplit_once(' ')
                .is_some_and(|(stack, cnt)| !stack.is_empty() && cnt.trim().parse::<i64>().is_ok())
        })
}

// ============================================================================
// 6. Specialized Feeds
// ============================================================================

async fn change_events_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = read_oneuptime_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::ChangeEvents,
    )
    .await?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let val: Value = serde_json::from_slice(&decoded)
        .map_err(|_| json_refusal(StatusCode::BAD_REQUEST, "Change events body must be JSON."))?;

    let candidates: Vec<Value> = match val {
        Value::Array(arr) => arr,
        Value::Object(ref obj) if obj.get("events").is_some_and(Value::is_array) => obj
            .get("events")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        Value::Object(_) => vec![val],
        _ => {
            return Err(json_refusal(
                StatusCode::BAD_REQUEST,
                "Expected JSON object or array of change events.",
            ))
        }
    };

    let now_iso = Utc::now().to_rfc3339();
    let mut rows = Vec::new();
    let mut skipped = 0usize;

    for ev in candidates {
        let Some(obj) = ev.as_object() else {
            skipped += 1;
            continue;
        };
        let title = obj
            .get("title")
            .or_else(|| obj.get("summary"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if title.is_empty() {
            skipped += 1;
            continue;
        }
        rows.push(json!({
            "projectId": policy.project_id,
            "time": obj.get("time").or_else(|| obj.get("timestamp")).and_then(Value::as_str).unwrap_or(&now_iso),
            "title": title,
            "kind": obj.get("kind").or_else(|| obj.get("type")).and_then(Value::as_str).unwrap_or("deploy"),
            "serviceName": obj.get("serviceName").or_else(|| obj.get("service")).and_then(Value::as_str).unwrap_or(""),
            "attributes": flatten_string_map(obj),
        }));
    }

    write_rows_http(state.ingest_buffer.as_ref(), "ChangeEventV1", &rows).await?;

    Ok((
        StatusCode::OK,
        Json(json!({ "ingested": rows.len(), "skipped": skipped })),
    )
        .into_response())
}

#[derive(Debug, Deserialize, Default)]
struct SecurityEventQuery {
    format: Option<String>,
}

async fn security_events_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    Query(query): Query<SecurityEventQuery>,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = compatible_key(&headers, &[KeyScheme::Basic]);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::SecurityEvents,
    )
    .await?;
    check_project_signal_shed_429(
        &state.shedding,
        &policy.project_id,
        IngestSignal::SecurityEvents,
    )?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let val: Value = serde_json::from_slice(&decoded).map_err(|_| {
        json_refusal(
            StatusCode::BAD_REQUEST,
            "Security events body must be valid JSON.",
        )
    })?;

    let explicit_format = query
        .format
        .as_deref()
        .or_else(|| header_str(&headers, "x-oneuptime-security-event-format"))
        .map(|s| s.trim().to_ascii_lowercase());

    let items: Vec<Value> = match val {
        Value::Array(arr) => arr,
        Value::Object(ref obj) if obj.get("events").is_some_and(Value::is_array) => obj
            .get("events")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        Value::Object(_) => vec![val],
        _ => {
            return Err(json_refusal(
                StatusCode::BAD_REQUEST,
                "Expected JSON object or array of security events.",
            ))
        }
    };

    let now_iso = Utc::now().to_rfc3339();
    let rows: Vec<Value> = items
        .into_iter()
        .filter_map(|ev| {
            normalize_security_event(
                &policy.project_id,
                &ev,
                explicit_format.as_deref(),
                &now_iso,
            )
        })
        .collect();

    write_rows_http(state.ingest_buffer.as_ref(), "SecurityEventItemV1", &rows).await?;

    Ok((StatusCode::OK, Json(json!({ "ingested": rows.len() }))).into_response())
}

fn normalize_security_event(
    project_id: &str,
    ev: &Value,
    explicit_format: Option<&str>,
    now_iso: &str,
) -> Option<Value> {
    let obj = ev.as_object()?;
    let dialect = explicit_format.unwrap_or_else(|| {
        if obj.contains_key("class_uid") && obj.contains_key("category_uid") {
            "ocsf"
        } else if obj.contains_key("metadata")
            && obj
                .get("metadata")
                .and_then(Value::as_object)
                .is_some_and(|m| m.contains_key("event_type"))
        {
            "udm"
        } else if obj.contains_key("scenario") && obj.contains_key("decisions") {
            "crowdsec"
        } else if obj.contains_key("cluster_name") && obj.contains_key("workload_name") {
            "neuvector"
        } else {
            "generic"
        }
    });

    let (title, severity, class_uid) = match dialect {
        "ocsf" => (
            obj.get("message")
                .or_else(|| obj.get("activity_name"))
                .and_then(Value::as_str)
                .unwrap_or("OCSF event")
                .to_string(),
            obj.get("severity")
                .and_then(Value::as_str)
                .unwrap_or("Medium")
                .to_string(),
            obj.get("class_uid").and_then(Value::as_u64).unwrap_or(1001),
        ),
        "udm" => (
            obj.get("metadata")
                .and_then(|m| m.get("event_type"))
                .and_then(Value::as_str)
                .unwrap_or("UDM event")
                .to_string(),
            obj.get("security_result")
                .and_then(|r| r.get("severity"))
                .and_then(Value::as_str)
                .unwrap_or("MEDIUM")
                .to_string(),
            2004,
        ),
        "crowdsec" => (
            obj.get("scenario")
                .and_then(Value::as_str)
                .unwrap_or("crowdsec alert")
                .to_string(),
            "HIGH".to_string(),
            2001,
        ),
        "neuvector" => (
            obj.get("name")
                .or_else(|| obj.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("neuvector alert")
                .to_string(),
            obj.get("level")
                .and_then(Value::as_str)
                .unwrap_or("Warning")
                .to_string(),
            2001,
        ),
        _ => (
            obj.get("title")
                .or_else(|| obj.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("security event")
                .to_string(),
            obj.get("severity")
                .and_then(Value::as_str)
                .unwrap_or("INFO")
                .to_string(),
            0,
        ),
    };

    Some(json!({
        "projectId": project_id,
        "time": obj.get("time").or_else(|| obj.get("timestamp")).and_then(Value::as_str).unwrap_or(now_iso),
        "dialect": dialect,
        "classUid": class_uid,
        "title": title,
        "severity": severity,
        "attributes": flatten_string_map(obj),
    }))
}

async fn openlineage_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = read_token_or(&headers, extract_bearer_token(&headers));
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::OpenLineage,
    )
    .await?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let val: Value = serde_json::from_slice(&decoded)
        .map_err(|_| json_refusal(StatusCode::BAD_REQUEST, "Invalid OpenLineage JSON."))?;

    let list: Vec<Value> = match val {
        Value::Array(a) => a,
        Value::Object(_) => vec![val],
        _ => Vec::new(),
    };
    let valid_events: Vec<Value> = list
        .into_iter()
        .filter(|ev| {
            ev.get("job").and_then(Value::as_object).is_some_and(|job| {
                job.get("namespace")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
                    && job
                        .get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
            })
        })
        .collect();

    if valid_events.is_empty() {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "The request holds no OpenLineage event with a job namespace and name.",
        ));
    }

    let accepted = if let Some(ref feed_store) = state.feed_store {
        feed_store
            .record_openlineage(&policy.project_id, &valid_events)
            .await
            .map_err(|err| {
                tracing::warn!(
                    project_id = %policy.project_id,
                    error = %err,
                    "openlineage feed persistence failed"
                );
                json_refusal(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    UNEXPLAINED_SERVER_ERROR_MESSAGE,
                )
            })?
    } else {
        let count = valid_events.len();
        for ev in valid_events {
            state.record_side_effect("openlineage", &policy.project_id, ev);
        }
        count
    };

    Ok((StatusCode::OK, Json(json!({ "accepted": accepted }))).into_response())
}

async fn dbt_artifacts_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = read_token_or(&headers, extract_bearer_token(&headers));
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::DbtArtifacts,
    )
    .await?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let val: Value = serde_json::from_slice(&decoded)
        .map_err(|_| json_refusal(StatusCode::BAD_REQUEST, "Invalid dbt artifacts JSON."))?;
    let Some(obj) = val.as_object() else {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "dbt body must be a JSON object.",
        ));
    };

    let manifest = obj.get("manifest").and_then(Value::as_object);
    let run_results = obj
        .get("run_results")
        .or_else(|| obj.get("runResults"))
        .and_then(Value::as_object);

    if manifest.is_none() && run_results.is_none() {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "Send dbt's manifest.json as manifest, its run_results.json as run_results, or both.",
        ));
    }

    let project_name = obj
        .get("project")
        .and_then(Value::as_str)
        .map(|s| s.trim().chars().take(200).collect::<String>());

    let summary = if let Some(ref feed_store) = state.feed_store {
        feed_store
            .record_dbt_artifacts(
                &policy.project_id,
                project_name.as_deref(),
                manifest,
                run_results,
            )
            .await
            .map_err(|err| {
                tracing::warn!(
                    project_id = %policy.project_id,
                    error = %err,
                    "dbt artifacts persistence failed"
                );
                json_refusal(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    UNEXPLAINED_SERVER_ERROR_MESSAGE,
                )
            })?
    } else {
        let models_count = manifest
            .and_then(|m| m.get("nodes"))
            .and_then(Value::as_object)
            .map_or(0, Map::len);
        let sources_count = manifest
            .and_then(|m| m.get("sources"))
            .and_then(Value::as_object)
            .map_or(0, Map::len);
        let results_count = run_results
            .and_then(|r| r.get("results"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let summary = json!({
            "project": project_name,
            "modelsMatched": models_count,
            "sourcesMatched": sources_count,
            "resultsRecorded": results_count,
        });
        state.record_side_effect("dbt", &policy.project_id, summary.clone());
        summary
    };

    Ok((StatusCode::OK, Json(summary)).into_response())
}

async fn kubernetes_cost_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok((StatusCode::OK, Json(json!({}))).into_response());
    }
    let token = read_oneuptime_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::KubernetesCost,
    )
    .await?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let val: Value = serde_json::from_slice(&decoded).map_err(|_| {
        json_refusal(
            StatusCode::BAD_REQUEST,
            "Request body must be a JSON object.",
        )
    })?;
    let Some(obj) = val.as_object() else {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "Request body must be a JSON object.",
        ));
    };
    let cluster_name = obj
        .get("clusterName")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if cluster_name.is_empty() {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "clusterName is required and must be a non-empty string.",
        ));
    }
    let Some(allocations) = obj.get("allocations").and_then(Value::as_array) else {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "allocations must be an array.",
        ));
    };
    if allocations.len() > MAX_K8S_COST_ALLOCATIONS {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            format!(
                "allocations must contain at most {MAX_K8S_COST_ALLOCATIONS} rows per request. Chunk the payload."
            ),
        ));
    }
    if allocations.is_empty() {
        return Ok((StatusCode::OK, Json(json!({}))).into_response());
    }

    let now_iso = Utc::now().to_rfc3339();
    let mut cost_rows = Vec::with_capacity(allocations.len());
    let mut metric_rows = Vec::with_capacity(allocations.len());

    for alloc in allocations {
        let total_cost = alloc
            .get("totalCost")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let namespace = alloc
            .get("namespace")
            .and_then(Value::as_str)
            .unwrap_or("default");
        cost_rows.push(json!({
            "projectId": policy.project_id,
            "time": now_iso,
            "clusterName": cluster_name,
            "namespace": namespace,
            "totalCost": total_cost,
            "raw": alloc,
        }));
        metric_rows.push(json!({
            "projectId": policy.project_id,
            "time": now_iso,
            "name": "k8s.cost.total",
            "value": total_cost,
            "attributes": {
                "k8s.cluster.name": cluster_name,
                "k8s.namespace.name": namespace,
            },
            "source": "kubernetes-cost",
        }));
    }

    write_rows_http(
        state.ingest_buffer.as_ref(),
        "KubernetesCostAllocationV1",
        &cost_rows,
    )
    .await?;
    write_rows_http(state.ingest_buffer.as_ref(), "MetricItemV3", &metric_rows).await?;

    Ok((StatusCode::OK, Json(json!({}))).into_response())
}

async fn product_analytics_events_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = read_oneuptime_token(&headers);
    let origin = header_str(&headers, "origin");
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::SessionReplay,
    )
    .await?;

    if body.len() > PRODUCT_ANALYTICS_MAX_BATCH_BYTES {
        return Ok((
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({
                "reason": "payload-too-large",
                "message": format!(
                    "A product analytics batch may not exceed {PRODUCT_ANALYTICS_MAX_BATCH_BYTES} bytes."
                ),
            })),
        )
            .into_response());
    }

    // Read as the session replay routes read them, refused in Node's words
    // with the product analytics answer's own `{ reason, message }`.
    let (app_id, recorder_kind) = match crate::session_replay::read_replay_headers(&headers) {
        Ok(read) => read,
        Err((reason, message)) => {
            return Ok((
                StatusCode::BAD_REQUEST,
                Json(json!({ "reason": reason, "message": message })),
            )
                .into_response())
        }
    };

    let parsed: Value = serde_json::from_slice(&body).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "reason": "not-an-object",
                "message": "The product analytics batch could not be read."
            })),
        )
            .into_response()
    })?;
    let Some(obj) = parsed.as_object() else {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "reason": "not-an-object",
                "message": "The product analytics batch could not be read."
            })),
        )
            .into_response());
    };

    let app_policy = if let Some(ref store) = state.analytics_app_store {
        match store.resolve(&policy.project_id, app_id).await {
            AnalyticsAppResolution::Allowed(app) => Some(app),
            AnalyticsAppResolution::Disabled(reason) => {
                return Ok(product_analytics_204(reason));
            }
            AnalyticsAppResolution::Unavailable(_) => {
                return Ok((
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({ "reason": "policy-unavailable" })),
                )
                    .into_response());
            }
        }
    } else {
        state
            .analytics_apps
            .read()
            .get(&app_id.to_ascii_lowercase())
            .cloned()
    };
    if let Some(app) = app_policy {
        if !app.enabled {
            return Ok(product_analytics_204("disabled"));
        }
        if !app.allowed_origins.is_empty() {
            if let Some(req_origin) = origin.map(str::trim).filter(|o| !o.is_empty()) {
                if !app
                    .allowed_origins
                    .iter()
                    .any(|o| o.eq_ignore_ascii_case(req_origin) || o == "*")
                {
                    return Ok((
                        StatusCode::FORBIDDEN,
                        Json(json!({ "reason": "origin-refused" })),
                    )
                        .into_response());
                }
            }
        }
        let consent = obj
            .get("consentState")
            .and_then(Value::as_str)
            .unwrap_or("");
        if app.require_consent && consent != "Granted" && consent != "NotRequired" {
            return Ok((
                StatusCode::CONFLICT,
                Json(json!({ "reason": "consent-required" })),
            )
                .into_response());
        }
    }

    let batch_id = obj
        .get("batchId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let dedup_key = if !batch_id.is_empty() {
        let key = format!("{}:{batch_id}", policy.project_id);
        match state
            .claim_dedup(DedupNamespace::ProductAnalytics, &key)
            .await
        {
            DedupClaimOutcome::Claimed => Some(key),
            DedupClaimOutcome::Duplicate => {
                return Ok(
                    (StatusCode::ACCEPTED, Json(json!({ "reason": "duplicate" }))).into_response(),
                );
            }
            DedupClaimOutcome::Unavailable => {
                return Ok((
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({ "reason": "dedup-unavailable" })),
                )
                    .into_response());
            }
        }
    } else {
        None
    };

    let now_iso = Utc::now().to_rfc3339();
    let events = obj
        .get("events")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rows: Vec<Value> = events
        .into_iter()
        .map(|ev| {
            json!({
                "projectId": policy.project_id,
                "appIdentifier": app_id,
                "recorderKind": recorder_kind,
                "time": now_iso,
                "event": ev,
            })
        })
        .collect();

    if let Err(resp) = write_rows_http(
        state.ingest_buffer.as_ref(),
        "RumProductAnalyticsEventV1",
        &rows,
    )
    .await
    {
        if let Some(ref key) = dedup_key {
            state
                .release_dedup(DedupNamespace::ProductAnalytics, key)
                .await;
        }
        return Err(resp);
    }

    Ok((StatusCode::ACCEPTED, Json(json!({ "reason": "accepted" }))).into_response())
}

fn product_analytics_204(reason: &'static str) -> Response {
    let mut resp = StatusCode::NO_CONTENT.into_response();
    resp.headers_mut().insert(
        "x-oneuptime-replay-reason",
        HeaderValue::from_static(reason),
    );
    resp
}

async fn fivetran_webhook_ingest(
    State(state): State<TelemetryState>,
    Path(ingestion_key_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    // An unknown key and a wrong signature are refused alike, so the URL
    // tells nothing of which keys exist.
    let refuse = || {
        json_error(
            StatusCode::FORBIDDEN,
            "This delivery is not signed with the ingestion key the URL names. Set the Fivetran webhook's secret to the ingestion key whose ID is in the URL.",
        )
    };

    if !is_uuid(&ingestion_key_id) {
        return Err(refuse());
    }
    let found = state
        .key_store
        .find_key_by_id(&ingestion_key_id)
        .await
        .map_err(|err| thrown_refusal(&err))?;
    let Some(key) = found else {
        return Err(refuse());
    };
    let Some(sig) = header_str(&headers, "x-fivetran-signature-256") else {
        return Err(refuse());
    };
    if key.secret_key.is_empty() || !verify_hmac_sha256_hex(key.secret_key.as_bytes(), &body, sig) {
        return Err(refuse());
    }
    // Signed with the key: it is then checked as every ingest route's is.
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        Some(key.secret_key.as_str()),
        TelemetryIngestSurface::SyncWebhooks,
    )
    .await?;

    let payload: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    if let Some(ref feed_store) = state.feed_store {
        feed_store
            .record_fivetran_webhook(&policy.project_id, &payload)
            .await
            .map_err(|err| {
                tracing::warn!(
                    project_id = %policy.project_id,
                    error = %err,
                    "fivetran webhook persistence failed"
                );
                json_refusal(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    UNEXPLAINED_SERVER_ERROR_MESSAGE,
                )
            })?;
    } else {
        state.record_side_effect("fivetran", &policy.project_id, payload);
    }
    Ok((StatusCode::OK, Json(json!({ "accepted": 1 }))).into_response())
}

async fn airbyte_webhook_ingest(
    State(state): State<TelemetryState>,
    Path(ingestion_key): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    // The URL carries the key, unless the request names one itself.
    let token = read_token_or(&headers, Some(ingestion_key.trim().to_string()));
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::SyncWebhooks,
    )
    .await?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let payload: Value = serde_json::from_slice(&decoded).unwrap_or_else(|_| json!({}));
    if let Some(ref feed_store) = state.feed_store {
        feed_store
            .record_airbyte_webhook(&policy.project_id, &payload)
            .await
            .map_err(|err| {
                tracing::warn!(
                    project_id = %policy.project_id,
                    error = %err,
                    "airbyte webhook persistence failed"
                );
                json_refusal(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    UNEXPLAINED_SERVER_ERROR_MESSAGE,
                )
            })?;
    } else {
        state.record_side_effect("airbyte", &policy.project_id, payload);
    }
    Ok((StatusCode::OK, Json(json!({ "accepted": 1 }))).into_response())
}

async fn opamp_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let token = read_oneuptime_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::HostCollectorManagement,
    )
    .await?;

    // A host's collector sends the host's telemetry, not one service's.
    if policy.pinned_service_name.is_some() {
        return Err(json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "This telemetry ingestion key is pinned to a single service, so it cannot manage a host's collector: a host sends the host's telemetry, not one service's. Use an unpinned server ingestion key.",
        ));
    }

    let ct = header_str(&headers, "content-type")
        .unwrap_or("")
        .to_ascii_lowercase();
    if !ct.starts_with("application/x-protobuf") {
        return Err(json_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Send an OpAMP AgentToServer message as application/x-protobuf.",
        ));
    }

    let decoded = decode_body_http(&headers, &body, OPAMP_MAX_BYTES, OPAMP_MAX_BYTES, false)?;

    // Parse OpAMP AgentToServer protobuf (field 1: bytes instance_uid, field 2: uint64 sequence_num)
    let mut reader = ProtoReader::new(&decoded);
    let mut instance_uid: Vec<u8> = Vec::new();
    let mut sequence_num: u64 = 0;
    while reader.has_remaining() {
        let (field, wt) = reader.read_tag().map_err(|_| {
            json_error(
                StatusCode::BAD_REQUEST,
                "Malformed OpAMP AgentToServer protobuf.",
            )
        })?;
        match (field, wt) {
            (1, 2) => {
                instance_uid = reader
                    .read_bytes()
                    .map_err(|_| json_error(StatusCode::BAD_REQUEST, "Truncated instance_uid."))?
                    .to_vec();
            }
            (2, 0) => {
                sequence_num = reader
                    .read_varint()
                    .map_err(|_| json_error(StatusCode::BAD_REQUEST, "Truncated sequence_num."))?;
            }
            _ => {
                reader
                    .skip_field(wt)
                    .map_err(|_| json_error(StatusCode::BAD_REQUEST, "Malformed OpAMP field."))?;
            }
        }
    }

    if instance_uid.is_empty() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "OpAMP AgentToServer requires non-empty instance_uid.",
        ));
    }

    let mut capabilities: u64 = 0x03;
    let mut remote_config: Option<(String, Option<String>)> = None;
    if let Some(ref feed_store) = state.feed_store {
        let resp_data = feed_store
            .record_opamp(&policy.project_id, &decoded, &instance_uid, sequence_num)
            .await
            .map_err(|err| {
                tracing::warn!(
                    project_id = %policy.project_id,
                    error = %err,
                    "opamp persistence failed"
                );
                json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    UNEXPLAINED_SERVER_ERROR_MESSAGE,
                )
            })?;
        capabilities = resp_data.capabilities;
        if let Some(yaml) = resp_data.remote_config_yaml {
            remote_config = Some((yaml, resp_data.remote_config_hash));
        }
    } else {
        state.record_side_effect(
            "opamp",
            &policy.project_id,
            json!({
                "instanceUid": hex::encode(&instance_uid),
                "sequenceNum": sequence_num,
            }),
        );
    }

    // Encode OpAMP ServerToAgent (field 1: bytes instance_uid, field 3: uint64 capabilities, optional field 4: remote_config)
    let mut writer = ProtoWriter::new();
    writer.write_bytes_field(1, &instance_uid);
    writer.write_varint_field(3, capabilities);
    if let Some((yaml, config_hash)) = remote_config {
        let mut config_file = ProtoWriter::new();
        config_file.write_bytes_field(1, yaml.as_bytes());
        config_file.write_bytes_field(2, b"text/yaml");
        let mut map_entry = ProtoWriter::new();
        map_entry.write_bytes_field(1, b"");
        map_entry.write_bytes_field(2, &config_file.into_bytes());
        let mut config_map = ProtoWriter::new();
        config_map.write_bytes_field(1, &map_entry.into_bytes());
        let mut remote_cfg = ProtoWriter::new();
        remote_cfg.write_bytes_field(1, &config_map.into_bytes());
        let hash_bytes = config_hash
            .map(|h| h.into_bytes())
            .unwrap_or_else(|| crate::wire::sha256_hex(yaml.as_bytes()).into_bytes());
        remote_cfg.write_bytes_field(2, &hash_bytes);
        writer.write_bytes_field(4, &remote_cfg.into_bytes());
    }
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/x-protobuf")],
        Bytes::from(writer.into_bytes()),
    )
        .into_response())
}

async fn dsyms_upload(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok((StatusCode::OK, Json(json!({}))).into_response());
    }
    let token = read_token_or(&headers, bearer_as_sent(&headers));
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Dsym,
    )
    .await?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let ct = header_str(&headers, "content-type").unwrap_or("");
    let upload = if ct.to_ascii_lowercase().contains("multipart/form-data") {
        let mp = parse_multipart_form(ct, &decoded, MAX_DSYM_FILES_PER_REQUEST)
            .map_err(map_wire_codec_error)?;
        // Text fields alone hold no symbol files: Node reads them as a body without any.
        if mp.files.is_empty() {
            DsymUpload::Json(Value::Null)
        } else {
            let app_name = mp.field("appName").unwrap_or("").to_string();
            let parts = mp
                .files
                .into_iter()
                .map(|file| UploadedDsymPart {
                    field_name: file.field_name,
                    file_name: file.file_name,
                    bytes: file.bytes,
                })
                .collect();
            DsymUpload::Parts { app_name, parts }
        }
    } else {
        dsym::read_json_upload(ct, &decoded).map_err(IntoResponse::into_response)?
    };
    let store_ref: &dyn DsymStoreBackend = match state.dsym_store.as_deref() {
        Some(backend) => backend,
        None => state.dsyms.as_ref(),
    };
    dsym::upload_dsyms_with_worker(store_ref, &state.dsym_worker, &policy, upload)
        .await
        .map(|answer| Json(answer).into_response())
        .map_err(IntoResponse::into_response)
}

async fn android_agent_log_sessions(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let token = read_oneuptime_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::AndroidAgentLogSessions,
    )
    .await?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let val: Value = serde_json::from_slice(&decoded).map_err(|_| {
        json_error(
            StatusCode::BAD_REQUEST,
            "Send the device's host name (hostName) and the sessions it has, as JSON.",
        )
    })?;
    let host_name = val
        .get("hostName")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if host_name.is_empty() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Send the device's host name (hostName) and the sessions it has, as JSON.",
        ));
    }

    if let Some(ref feed_store) = state.feed_store {
        let answer = feed_store
            .exchange_android_log_sessions(&policy.project_id, &host_name, &val)
            .await
            .map_err(|err| {
                tracing::warn!(
                    project_id = %policy.project_id,
                    host_name = %host_name,
                    error = %err,
                    "android log sessions exchange failed"
                );
                json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    UNEXPLAINED_SERVER_ERROR_MESSAGE,
                )
            })?;
        return Ok((StatusCode::OK, Json(answer)).into_response());
    }

    state.record_side_effect("android-log-sessions", &policy.project_id, val);
    Ok((
        StatusCode::OK,
        Json(json!({ "hostName": host_name, "sessions": [] })),
    )
        .into_response())
}

// ============================================================================
// 7. Internal Telemetry Writer & Metrics Endpoints
// ============================================================================

async fn telemetry_writer_insert(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_writer_forwarding_enabled() {
        return Err(json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "This pod forwards telemetry inserts and does not accept /telemetry-writer/insert.",
        ));
    }

    let estimated_bytes = body.len() as u64;
    let Some(_guard) = state.shedding.try_acquire_writer(estimated_bytes) else {
        return Err(json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "Telemetry writer is at its inflight capacity; retry with backoff.",
        ));
    };

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;

    let ct = header_str(&headers, "content-type")
        .unwrap_or("")
        .to_ascii_lowercase();
    if ct.contains("ndjson") {
        let text = String::from_utf8_lossy(&decoded);
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
        let Some(meta_line) = lines.next() else {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "Empty NDJSON telemetry writer body.",
            ));
        };
        let meta: Value = serde_json::from_str(meta_line)
            .map_err(|_| json_error(StatusCode::BAD_REQUEST, "Invalid NDJSON metadata line."))?;
        let table = meta
            .get("tableName")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if table.is_empty() {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "tableName is required in NDJSON header.",
            ));
        }
        let mut rows = Vec::new();
        for line in lines {
            let v: Value = serde_json::from_str(line)
                .map_err(|_| json_error(StatusCode::BAD_REQUEST, "Malformed NDJSON row."))?;
            rows.push(v);
        }
        write_rows_http(state.ingest_buffer.as_ref(), table, &rows).await?;
        return Ok((
            StatusCode::OK,
            Json(json!({ "tableName": table, "insertedRows": rows.len() })),
        )
            .into_response());
    }

    let payload: Value = serde_json::from_slice(&decoded)
        .map_err(|_| json_error(StatusCode::BAD_REQUEST, "Invalid JSON writer insert body."))?;
    let table = payload
        .get("tableName")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let Some(rows) = payload.get("rows").and_then(Value::as_array) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "rows array is required.",
        ));
    };
    if table.is_empty() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "tableName is required.",
        ));
    }

    write_rows_http(state.ingest_buffer.as_ref(), table, rows).await?;

    Ok((
        StatusCode::OK,
        Json(json!({ "tableName": table, "insertedRows": rows.len() })),
    )
        .into_response())
}

async fn telemetry_writer_shed_rate(State(state): State<TelemetryState>) -> Response {
    let shed_count = state.shedding.writer_shed_count();
    (StatusCode::OK, Json(json!({ "shedCount": shed_count }))).into_response()
}

async fn metrics_queue_size(State(state): State<TelemetryState>) -> Response {
    match state.job_enqueuer.backlog_size().await {
        Ok(queue_size) => {
            (StatusCode::OK, Json(json!({ "queueSize": queue_size }))).into_response()
        }
        // Node hands the failure to its error handler (next(err)), whose
        // answer says nothing of the store's error.
        Err(_) => json_refusal(
            StatusCode::INTERNAL_SERVER_ERROR,
            UNEXPLAINED_SERVER_ERROR_MESSAGE,
        ),
    }
}

// ============================================================================
// Internal Helpers
// ============================================================================

fn json_value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn flatten_string_map(obj: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in obj {
        match v {
            Value::String(s) => {
                out.insert(k.clone(), json!(s));
            }
            Value::Number(n) => {
                out.insert(k.clone(), json!(n.to_string()));
            }
            Value::Bool(b) => {
                out.insert(k.clone(), json!(b.to_string()));
            }
            _ => {}
        }
    }
    out
}

pub(crate) fn severity_number_from_text(sev: &str) -> u8 {
    match sev.to_ascii_uppercase().as_str() {
        "TRACE" => 1,
        "DEBUG" => 5,
        "INFO" | "NOTICE" => 9,
        "WARN" | "WARNING" => 13,
        "ERROR" | "ERR" => 17,
        "FATAL" | "CRITICAL" | "CRIT" | "ALERT" | "EMERG" => 21,
        _ => 9,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mqtt_auth_secrets_are_redacted_in_debug() {
        let pkt = MqttPacket::Connect {
            client_id: "device-1".to_string(),
            username: Some("user".to_string()),
            password: Some(b"mqtt-secret-pass".to_vec()),
            will: None,
            keep_alive: 60,
        };
        let pkt_dbg = format!("{pkt:?}");
        assert!(pkt_dbg.contains("[REDACTED]"));
        assert!(!pkt_dbg.contains("mqtt-secret-pass"));
        assert!(!pkt_dbg.contains(&format!("{:?}", b"mqtt-secret-pass")));

        let auth = MqttSessionAuth::ServerKey {
            project_id: "proj-1".to_string(),
            key_id: "key-1".to_string(),
            secret_digest: "deadbeefsecret123456".to_string(),
        };
        let auth_dbg = format!("{auth:?}");
        assert!(auth_dbg.contains("[REDACTED]"));
        assert!(!auth_dbg.contains("deadbeefsecret123456"));

        let dev = MqttSessionAuth::Device {
            project_id: "proj-1".to_string(),
            credential_id: "cred-1".to_string(),
            fleet_name: "fleet-a".to_string(),
            external_id: "ext-1".to_string(),
            secret_digest: "device-secret-digest-999".to_string(),
        };
        let dev_dbg = format!("{dev:?}");
        assert!(dev_dbg.contains("[REDACTED]"));
        assert!(!dev_dbg.contains("device-secret-digest-999"));
    }
}
