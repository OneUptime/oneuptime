//! Phase 3.3 (#13717): Secondary Telemetry Protocols, Syslog UDP/TCP Listener,
//! Pure-Rust MQTT v3.1.1 Broker (TCP + WebSocket), Cloud Streams (AWS Firehose,
//! GCP Pub/Sub, Azure Event Hubs, Vercel Log Drain), Pyroscope, Specialized
//! Feeds, and Internal Telemetry-Writer Endpoints.

use crate::auth::{
    authenticate_http, bearer_as_sent, check_project_signal_shed_429, check_telemetry_token,
    ingestion_disabled_ok_response, read_oneuptime_token, read_token_or, stamp_key_use,
    thrown_refusal, CloudStreamLookup, CloudStreamRefusalReason, CloudStreamSighting, IngestSignal,
    IngestionKeyError, KeyType, OidcVerifyError, TelemetryIngestSurface, TelemetryKeyStore,
    TelemetryState,
};
use crate::compatible::{compatible_key, decode_base64_like_node, KeyScheme};
use crate::dbt::{read_dbt_manifest, DATA_CHECK_METRIC_DESCRIPTION, DATA_CHECK_METRIC_NAME};
use crate::dsym::{self, DsymStoreBackend, DsymUpload, UploadedDsymPart};
use crate::host_collector;
use crate::otlp_bridge::{
    budget_gate, count_batch, datetime_to_unix_nano, ingest_otlp_logs, ingest_otlp_logs_raw,
    ingest_otlp_metrics_raw, ingest_otlp_profiles, kv_str, materialize_otlp_logs_to_json,
    materialize_otlp_metrics_to_json, service_name_header, OverBudget,
};
use crate::pushed_alerts::{
    requested_connection_id, PushedConnectionAlerts, PushedConnectionRefusal,
};
use crate::secondary_decoders::{
    build_kubernetes_cost_rows_and_metrics, cloudwatch_json_metric_to_otlp,
    cloudwatch_log_event_to_otlp, decode_pyroscope_payload_to_otlp, mqtt_payload_to_otlp_metrics,
    resolve_kubernetes_cluster_id, try_decode_firehose_otlp10_metrics, wrap_scope_logs,
    DEFAULT_SECONDARY_RETENTION_DAYS,
};
use crate::secondary_stores::{DedupClaimOutcome, DedupNamespace};
use crate::wire::{
    capture_request_id, decode_body_http, decode_http_body, extract_bearer_token, gunzip_bounded,
    header_str, is_gzip_magic, json_error, json_refusal, json_refusal_with_retry_after,
    map_wire_codec_error, parse_multipart_form, unexplained_refusal_response, verify_hmac_sha1_hex,
    verify_hmac_sha256_hex, write_ch_rows, write_rows_http, ProtoReader, WireCodecError,
    UNEXPLAINED_SERVER_ERROR_MESSAGE,
};
use axum::body::Bytes;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Datelike, NaiveDateTime, TimeZone, Utc};
use ou_config::EnvSource;
use ou_db_ch::change_events::{
    build_change_event_db_row, extract_change_event_entries, parse_change_event_entry,
    resolve_change_event_service_name, ChangeEventEntityRef,
    DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS, MAX_CHANGE_EVENTS_PER_REQUEST,
};
use ou_db_ch::IngestBuffer;
use ou_monitor::probe_flow_syslog::{
    map_syslog_severity, syslog_facility_label, syslog_message_to_log_item_v3_row,
    syslog_severity_label, DEFAULT_SYSLOG_RETENTION_DAYS,
};
use ou_monitor::syslog_device_matcher::{find_syslog_device_in_project, SyslogDeviceAttribution};
use ou_network_events::syslog::normalizer::{
    normalize as normalize_syslog, NormalizedSyslogMessage,
};
use ou_network_events::syslog::vendor::{SyslogParseInput, SyslogParserId};
use ou_network_events::text::is_js_whitespace;
use ou_network_events::{mark_network_event, network_event_name, NetworkEventAttribute};
use ou_runtime::app_metrics::telemetry_ingest::{self, IngestRoute};
use ou_runtime::ingest_metrics::{ingest_metrics_middleware, route_ending, IngestRoutes};
use ou_security::event_normalizer::{
    extract_security_events_from_body, normalize_security_event, SecurityEventFormat,
    DEFAULT_SECURITY_EVENT_RETENTION_DAYS,
};
use ou_telemetry::auth::{BudgetCharge, BudgetSignal, RpmDecision};
use ou_telemetry::billable::estimate_row_bytes;
use ou_telemetry::ingestion_keys::{is_uuid, secret_digest, secret_digests_match};
use ou_telemetry::metric_catalog::MetricTypeEntry;
use ou_telemetry::otlp_codec::{
    canonical_severity_text_for_number, log_severity_number_from_text, AnyValue,
    InstrumentationScope, KeyValue, NumberDataPoint, NumberValue, OtlpLogRecord, OtlpLogsRequest,
    OtlpMetric, OtlpMetricData, OtlpMetricsRequest, OtlpResource, ResourceLogs, ResourceMetrics,
    ScopeLogs, ScopeMetrics,
};
use ou_telemetry::otlp_http::OtlpIngestService;
use ou_telemetry::service_resolution::{resolve_telemetry_retention_days, TelemetryPillar};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UdpSocket};
use uuid::Uuid;

pub use crate::host_collector::opamp::{
    HOST_COLLECTOR_OPAMP_SETTINGS_FILE, ONEUPTIME_OPAMP_SERVER_CAPABILITIES,
};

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
    let mut broker = MqttBroker::new(
        state.key_store.clone(),
        state.ingest_buffer.clone(),
        DEFAULT_MQTT_MAX_CONNECTIONS,
    );
    if let Some(ref svc) = state.otlp_service {
        broker = broker.with_otlp_service(Arc::clone(svc));
    }
    router_with_mqtt(state, Arc::new(broker))
}

/// What a secondary route that reads a body takes its caller's key with, by the route's path (with
/// or without `/telemetry`, and a trailing slash): the key its handler reads - from OneUptime's
/// headers, or where its clients send it - and the surface it writes to, as the handler hands
/// them to [`authenticate_http`]; and whether the handler answers before its key while ingestion
/// is switched off. `None` for a route that reads no body, or whose caller is told apart another
/// way (Firehose's and Pub/Sub's stream keys, a Fivetran delivery's signature over its body, the
/// writer's cluster key).
fn secondary_body_route(
    path: &str,
    headers: &HeaderMap,
) -> Option<(Option<String>, TelemetryIngestSurface, bool)> {
    use TelemetryIngestSurface as S;
    let path = path.strip_prefix("/telemetry").unwrap_or(path);
    let path = path.trim_end_matches('/');
    let oneuptime = || read_oneuptime_token(headers);
    let token_or_bearer = || read_token_or(headers, extract_bearer_token(headers));
    Some(match path {
        "/fluentd/v1/logs" => (oneuptime(), S::Fluent, true),
        "/syslog/v1/logs" => (oneuptime(), S::Syslog, true),
        "/vercel/v1/logs" => (oneuptime(), S::VercelLogDrain, true),
        "/pyroscope/ingest" | "/pyroscope/push.v1.PusherService/Push" => {
            (extract_pyroscope_token(headers), S::Pyroscope, true)
        }
        "/change-events/v1/ingest" => (oneuptime(), S::ChangeEvents, true),
        "/security-events/v1/ingest" => (
            compatible_key(headers, &[KeyScheme::Basic]),
            S::SecurityEvents,
            true,
        ),
        "/openlineage/api/v1/lineage" => (token_or_bearer(), S::OpenLineage, true),
        "/dbt/v1/artifacts" => (token_or_bearer(), S::DbtArtifacts, true),
        "/kubernetes-cost/ingest" => (oneuptime(), S::KubernetesCost, true),
        "/opamp/v1" => (oneuptime(), S::HostCollectorManagement, false),
        "/dsyms/v1/upload" => (
            read_token_or(headers, bearer_as_sent(headers)),
            S::Dsym,
            true,
        ),
        "/android-agent/v1/log-sessions" => (oneuptime(), S::AndroidAgentLogSessions, false),
        _ => {
            // The URL carries an Airbyte webhook's key, unless the request names one itself.
            let key = path.strip_prefix("/airbyte/v1/webhook/")?;
            if key.is_empty() || key.contains('/') {
                return None;
            }
            let key = percent_encoding::percent_decode_str(key).decode_utf8_lossy();
            (
                read_token_or(headers, Some(key.trim().to_string())),
                S::SyncWebhooks,
                true,
            )
        }
    })
}

/// A secondary route reads its body only once its caller's key is accepted (Node's
/// `RequestBodyAfterAuthentication`, #10222): the key its handler reads is checked here first -
/// missing or unknown, switched off, expired, of a type that may not write there - and refused in
/// the guard's own words, before a byte of the body is read. A key accepted goes on to the
/// handler, which reads the body and checks the key again, counting it against the key's requests
/// a minute. A query the handler cannot read it refuses before it reads the body, so such a
/// request goes on to it.
async fn key_before_body(
    State(state): State<TelemetryState>,
    request: Request,
    next: Next,
) -> Response {
    if !matches!(*request.method(), Method::POST | Method::PUT) {
        return next.run(request).await;
    }
    let path = request.uri().path();
    let Some((token, surface, answers_while_off)) = secondary_body_route(path, request.headers())
    else {
        return next.run(request).await;
    };
    if answers_while_off && state.shedding.is_ingestion_disabled() {
        return next.run(request).await;
    }
    let trimmed = path
        .strip_prefix("/telemetry")
        .unwrap_or(path)
        .trim_end_matches('/');
    let query_unread = match trimmed {
        "/pyroscope/ingest" => Query::<PyroscopeQuery>::try_from_uri(request.uri()).is_err(),
        "/security-events/v1/ingest" => {
            Query::<SecurityEventQuery>::try_from_uri(request.uri()).is_err()
        }
        _ => false,
    };
    if query_unread {
        return next.run(request).await;
    }
    let checked = check_telemetry_token(
        state.key_store.as_ref(),
        request.headers(),
        token.as_deref(),
        surface,
    )
    .await;
    match checked {
        Ok(_) => next.run(request).await,
        Err(refusal) => refusal.into_response(),
    }
}

/// What each secondary route's requests are counted under in the telemetry ingestion metrics, as
/// Node mounted `ingestMetricsMiddleware(signal, surface)` on each: none for OpAMP, the Android
/// agent's log sessions, MQTT over WebSocket (counted by the broker, message by message) and the
/// telemetry writer.
fn secondary_ingest_route(method: &Method, path: &str) -> Option<IngestRoute> {
    use TelemetryIngestSurface as S;
    if method != Method::POST {
        return None;
    }
    let webhooks = IngestRoute::new("webhooks", S::SyncWebhooks.as_slug());
    let pyroscope = IngestRoute::new("profiles", S::Pyroscope.as_slug());
    route_ending(
        path,
        &[
            (
                "/fluentd/v1/logs",
                IngestRoute::new("logs", S::Fluent.as_slug()),
            ),
            (
                "/syslog/v1/logs",
                IngestRoute::new("logs", S::Syslog.as_slug()),
            ),
            (
                "/aws-firehose/v1/metrics",
                IngestRoute::new("metrics", "aws-firehose"),
            ),
            (
                "/aws-firehose/v1/logs",
                IngestRoute::new("logs", "aws-firehose"),
            ),
            (
                "/gcp-pubsub/v1/logs",
                IngestRoute::new("logs", "gcp-pubsub"),
            ),
            (
                "/vercel/v1/logs",
                IngestRoute::new("logs", S::VercelLogDrain.as_slug()),
            ),
            ("/pyroscope/ingest", pyroscope),
            ("/pyroscope/push.v1.PusherService/Push", pyroscope),
            (
                "/change-events/v1/ingest",
                IngestRoute::new("change-events", S::ChangeEvents.as_slug()),
            ),
            (
                "/security-events/v1/ingest",
                IngestRoute::new("security-events", S::SecurityEvents.as_slug()),
            ),
            (
                "/openlineage/api/v1/lineage",
                IngestRoute::new("lineage", S::OpenLineage.as_slug()),
            ),
            (
                "/dbt/v1/artifacts",
                IngestRoute::new("artifacts", S::DbtArtifacts.as_slug()),
            ),
            (
                "/kubernetes-cost/ingest",
                IngestRoute::new("kubernetes-cost", S::KubernetesCost.as_slug()),
            ),
            ("/fivetran/v1/webhook/{ingestionKeyId}", webhooks),
            ("/airbyte/v1/webhook/{ingestionKey}", webhooks),
            (
                "/dsyms/v1/upload",
                IngestRoute::new("symbols", S::Dsym.as_slug()),
            ),
        ],
    )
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
    let key_state = state.clone();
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
            key_state,
            key_before_body,
        ))
        .layer(axum::middleware::from_fn_with_state(
            key_store,
            stamp_key_use,
        ))
        .layer(axum::middleware::from_fn(capture_request_id))
        .layer(axum::middleware::from_fn_with_state(
            secondary_ingest_route as IngestRoutes,
            ingest_metrics_middleware,
        ))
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

    let now = Utc::now();
    let now_ns = datetime_to_unix_nano(now);
    let mut grouped: BTreeMap<(String, String), Vec<OtlpLogRecord>> = BTreeMap::new();
    let mut total_records = 0usize;
    for rec in records {
        let (svc, host, otlp_rec) = fluent_record_to_otlp_log(rec, now_ns);
        grouped.entry((svc, host)).or_default().push(otlp_rec);
        total_records += 1;
    }
    let resource_logs: Vec<ResourceLogs> = grouped
        .into_iter()
        .map(|((svc, host), log_records)| {
            let mut res_attrs = Vec::new();
            if !svc.is_empty() {
                res_attrs.push(kv_str("service.name", svc));
            }
            if !host.is_empty() {
                res_attrs.push(kv_str("host.name", host));
            }
            ResourceLogs {
                resource: (!res_attrs.is_empty()).then_some(OtlpResource {
                    attributes: res_attrs,
                    dropped_attributes_count: 0,
                }),
                scope_logs: vec![ScopeLogs {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-fluent-ingest".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    log_records,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }
        })
        .collect();
    if !resource_logs.is_empty() {
        let req = OtlpLogsRequest { resource_logs };
        ingest_otlp_logs(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Refused,
        )
        .await?;
    }

    Ok((StatusCode::OK, Json(json!({ "ingested": total_records }))).into_response())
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

fn parse_flexible_timestamp_ns(val: Option<&Value>, now_ns: u64) -> u64 {
    match val {
        Some(Value::String(s)) => {
            let t = s.trim();
            if let Ok(dt) = DateTime::parse_from_rfc3339(t) {
                return datetime_to_unix_nano(dt.with_timezone(&Utc));
            }
            if let Ok(num) = t.parse::<f64>() {
                if num.is_finite() && num > 0.0 {
                    return if num >= 1e17 {
                        num as u64
                    } else if num >= 1e14 {
                        (num * 1_000.0) as u64
                    } else if num >= 1e11 {
                        (num * 1_000_000.0) as u64
                    } else {
                        (num * 1_000_000_000.0) as u64
                    };
                }
            }
            now_ns
        }
        Some(Value::Number(n)) => {
            if let Some(num) = n.as_f64().filter(|f| f.is_finite() && *f > 0.0) {
                if num >= 1e17 {
                    num as u64
                } else if num >= 1e14 {
                    (num * 1_000.0) as u64
                } else if num >= 1e11 {
                    (num * 1_000_000.0) as u64
                } else {
                    (num * 1_000_000_000.0) as u64
                }
            } else {
                now_ns
            }
        }
        _ => now_ns,
    }
}

fn fluent_record_to_otlp_log(record: Value, now_ns: u64) -> (String, String, OtlpLogRecord) {
    match record {
        Value::Object(mut obj) => {
            let body = obj
                .remove("message")
                .or_else(|| obj.remove("log"))
                .or_else(|| obj.remove("msg"))
                .map(|v| json_value_to_string(&v))
                .unwrap_or_else(|| Value::Object(obj.clone()).to_string());
            let raw_sev = obj
                .get("level")
                .or_else(|| obj.get("severity"))
                .or_else(|| obj.get("log_level"))
                .or_else(|| obj.get("lvl"))
                .or_else(|| obj.get("priority"))
                .or_else(|| obj.get("status"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let sev_num = {
                let n = if !raw_sev.is_empty() {
                    log_severity_number_from_text(raw_sev)
                } else {
                    let first = body
                        .trim_start()
                        .split(|c: char| !c.is_ascii_alphanumeric())
                        .find(|w| !w.is_empty())
                        .unwrap_or("");
                    log_severity_number_from_text(first)
                };
                if n > 0 {
                    n
                } else {
                    9
                }
            };
            let time_ns = parse_flexible_timestamp_ns(
                obj.get("time")
                    .or_else(|| obj.get("timestamp"))
                    .or_else(|| obj.get("@timestamp"))
                    .or_else(|| obj.get("date"))
                    .or_else(|| obj.get("ts")),
                now_ns,
            );
            let service = obj
                .get("service")
                .or_else(|| obj.get("service_name"))
                .or_else(|| obj.get("serviceName"))
                .or_else(|| obj.get("app"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let host = obj
                .get("host")
                .or_else(|| obj.get("hostname"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let attrs: Vec<KeyValue> = flatten_string_map(&obj)
                .into_iter()
                .map(|(k, v)| kv_str(k, json_value_to_string(&v)))
                .collect();
            (
                service,
                host,
                OtlpLogRecord {
                    time_unix_nano: time_ns,
                    observed_time_unix_nano: now_ns,
                    severity_number: sev_num,
                    severity_text: canonical_severity_text_for_number(sev_num).to_string(),
                    body: Some(AnyValue::String(body)),
                    attributes: attrs,
                    dropped_attributes_count: 0,
                    flags: 0,
                    trace_id: String::new(),
                    span_id: String::new(),
                    event_name: String::new(),
                },
            )
        }
        other => (
            String::new(),
            String::new(),
            OtlpLogRecord {
                time_unix_nano: now_ns,
                observed_time_unix_nano: now_ns,
                severity_number: 9,
                severity_text: "Information".to_string(),
                body: Some(AnyValue::String(json_value_to_string(&other))),
                attributes: Vec::new(),
                dropped_attributes_count: 0,
                flags: 0,
                trace_id: String::new(),
                span_id: String::new(),
                event_name: String::new(),
            },
        ),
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
    /// Everything after an RFC 3164 header, as the device wrote it: the text after the host
    /// name, with its tag still on it (Node's `content`). A vendor's own format often starts
    /// where a tag would be (`login failure for user ...`, `Client [mac] connected ...`), so
    /// this, not `message`, is what vendor parsers read. `None` when it would be `message`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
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
    /// The RFC 5424 structured data as the line wrote it, from its first `[` to the `]` that
    /// closes its last element (Node's `structuredDataRaw`). `None` without any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_data_raw: Option<String>,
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
        content: None,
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
        structured_data_raw: None,
    })
}

/// A message without the byte order mark RFC 5424 allows before it (`stripBom`): the
/// character, then the letters `BOM` that the RFC's own examples, and the devices that copied
/// them, write in its place, then the white space after it.
fn strip_bom(s: &str) -> &str {
    let without_mark = s.strip_prefix('\u{feff}').unwrap_or(s);
    without_mark
        .strip_prefix("BOM")
        .unwrap_or(without_mark)
        .trim_start_matches(is_js_whitespace)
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
    // The structured data as written: what the message leaves of it, but the space between.
    let written = parts[6].trim_start();
    let structured_data_raw = written
        .starts_with('[')
        .then(|| written.get(..written.len().saturating_sub(msg.len())))
        .flatten()
        .map(str::trim_end)
        .filter(|raw| !raw.is_empty())
        .map(str::to_string);
    Some(ParsedSyslogMessage {
        raw: raw.to_string(),
        message: strip_bom(msg).to_string(),
        content: None,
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
        structured_data_raw,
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
    // `get`: a line may start with any letters, and its fourth byte be inside one.
    let month = match trimmed.get(..3)? {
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
            content: None,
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
            structured_data_raw: None,
        });
    }

    if let Some(tag_no_colon) = host_or_tag.strip_suffix(':') {
        let (app_name, proc_id) = split_syslog_tag(tag_no_colon);
        let message = strip_bom(remainder);
        return Some(ParsedSyslogMessage {
            raw: raw.to_string(),
            message: message.to_string(),
            // No host name: the tag stands in its place, and the content starts at the tag.
            content: content_unless_message(after_time.trim(), message),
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
            structured_data_raw: None,
        });
    }

    let hostname = Some(host_or_tag.to_string());
    if remainder.starts_with("CEF:") {
        return Some(ParsedSyslogMessage {
            raw: raw.to_string(),
            message: remainder.to_string(),
            content: None,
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
            structured_data_raw: None,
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

    let message = strip_bom(msg);
    Some(ParsedSyslogMessage {
        raw: raw.to_string(),
        message: message.to_string(),
        // The text after the host name, its tag still on it.
        content: content_unless_message(remainder.trim(), message),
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
        structured_data_raw: None,
    })
}

/// Node's `content`, kept only where it is not the message itself.
fn content_unless_message(content: &str, message: &str) -> Option<String> {
    (content != message).then(|| content.to_string())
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

/// What a syslog message says beyond its header (`SyslogEventNormalizer.normalizeParsed`): its
/// vendor's fields and the network event it is. An RFC 3164 tag is part of many vendors' own
/// format, so the content read is the tag and the message. `device_vendor` is the maker of the
/// network device the message is from, when it is known.
fn normalize_parsed_syslog(
    msg: &ParsedSyslogMessage,
    device_vendor: Option<&str>,
) -> NormalizedSyslogMessage {
    // The text after the header as the line wrote it; a message read from a probe's own fields
    // has its tag put back in front of it, as Node's probe ingest did.
    let content = msg
        .content
        .clone()
        .or_else(|| match (&msg.version, msg.app_name.as_deref()) {
            (None, Some(app)) if !app.is_empty() => Some(match msg.proc_id.as_deref() {
                Some(pid) if !pid.is_empty() => format!("{app}[{pid}]: {}", msg.message),
                _ => format!("{app}: {}", msg.message),
            }),
            _ => None,
        });
    normalize_syslog(
        &SyslogParseInput {
            message: &msg.message,
            content: content.as_deref(),
            hostname: msg.hostname.as_deref(),
            app_name: msg.app_name.as_deref(),
        },
        device_vendor,
    )
}

/// What a syslog line posted to `/syslog/v1/logs` says, and the network device of the project it
/// names (`SyslogIngestService.readVendorMessage`).
#[derive(Debug, Clone)]
struct SyslogReading {
    normalized: NormalizedSyslogMessage,
    device: Option<SyslogDeviceAttribution>,
}

impl SyslogReading {
    /// A line read with no device to go by.
    #[cfg(test)]
    fn without_device(msg: &ParsedSyslogMessage) -> Self {
        Self::with_device(msg, normalize_parsed_syslog(msg, None), None)
    }

    /// A line read, once the device it names is known. A format with no mark of its own is read
    /// again with the device's maker. And this endpoint is also where servers send their syslog:
    /// a server writes the same sshd and kernel lines an access point does, so such a line is a
    /// network event only on the log of a network device. From any other host it keeps its
    /// fields and the event's name, without the domain that would list a server's failed logins
    /// among what happened on the network. A line in a network vendor's own format can only have
    /// come from network equipment, and is an event wherever it came from.
    fn with_device(
        msg: &ParsedSyslogMessage,
        mut normalized: NormalizedSyslogMessage,
        device: Option<SyslogDeviceAttribution>,
    ) -> Self {
        match &device {
            Some(found)
                if normalized.parser_id.is_none() && !found.device.vendor_text.is_empty() =>
            {
                normalized = normalize_parsed_syslog(msg, Some(found.device.vendor_text.as_str()));
            }
            None if normalized.parser_id == Some(SyslogParserId::Linux) => {
                normalized
                    .attributes
                    .remove(NetworkEventAttribute::Domain.key());
            }
            _ => {}
        }
        Self { normalized, device }
    }
}

/// A line read with the device of the project it names, found by what it says: a relay posts for
/// many devices from one address. Nothing here may fail a message: a lookup that errors leaves it
/// without a device.
async fn read_syslog_message(
    pool: Option<&PgPool>,
    project_id: Option<Uuid>,
    msg: &ParsedSyslogMessage,
) -> SyslogReading {
    let normalized = normalize_parsed_syslog(msg, None);
    let device = match (pool, project_id) {
        (Some(pool), Some(project_id)) => find_syslog_device_in_project(
            pool,
            project_id,
            &normalized.identity,
            normalized.header_hostname.as_deref(),
        )
        .await
        .unwrap_or_else(|error| {
            tracing::error!(%error, "syslog ingest could not match a message to a network device");
            None
        }),
        _ => None,
    };
    SyslogReading::with_device(msg, normalized, device)
}

/// The severity a syslog line is stored with: its priority's, else what its vendor's format
/// says (a CEF severity, RouterOS's topics), as Node's syslog ingest took it.
fn effective_syslog_severity(
    msg: &ParsedSyslogMessage,
    normalized: &NormalizedSyslogMessage,
) -> Option<u16> {
    if msg.priority.is_none() {
        normalized.severity.map(u16::from).or(msg.severity)
    } else {
        msg.severity
    }
}

/// Which device a syslog line that is a network event is about, when nothing matched it to a
/// device: the name the message gives itself, else its header's host name.
fn syslog_event_device(normalized: &NormalizedSyslogMessage) -> Option<String> {
    normalized
        .identity
        .hostname
        .clone()
        .or_else(|| normalized.header_hostname.clone())
}

/// What a syslog message is stored with under Node's keys (`SyslogAttribute`), whichever way
/// it arrived: the line as received, what its header says, its priority, its severity and
/// facility by code and by name, and its structured data, as written and parameter by
/// parameter. `severity` is the severity the log says it has.
pub fn syslog_message_attributes(
    msg: &ParsedSyslogMessage,
    severity: Option<u16>,
) -> Map<String, Value> {
    let mut attributes = Map::new();
    let mut put = |key: String, value: String| {
        attributes.insert(key, Value::String(value));
    };
    if !msg.raw.is_empty() {
        put("syslog.raw".to_string(), msg.raw.clone());
    }
    for (key, value) in [
        ("syslog.hostname", &msg.hostname),
        ("syslog.appName", &msg.app_name),
        ("syslog.processId", &msg.proc_id),
        ("syslog.messageId", &msg.msg_id),
    ] {
        if let Some(value) = value.as_deref().filter(|value| !value.is_empty()) {
            put(key.to_string(), value.to_string());
        }
    }
    if let Some(version) = msg.version {
        put("syslog.version".to_string(), version.to_string());
    }
    if let Some(priority) = msg.priority {
        put("syslog.priority".to_string(), priority.to_string());
    }
    if let Some(severity) = severity {
        put("syslog.severity.code".to_string(), severity.to_string());
        put(
            "syslog.severity.name".to_string(),
            syslog_severity_label(severity).to_string(),
        );
    }
    if let Some(facility) = msg.facility {
        put("syslog.facility.code".to_string(), facility.to_string());
        put(
            "syslog.facility.name".to_string(),
            syslog_facility_label(facility).to_string(),
        );
    }
    if let Some(raw) = msg
        .structured_data_raw
        .as_deref()
        .filter(|raw| !raw.is_empty())
    {
        put("syslog.structured.raw".to_string(), raw.to_string());
    }
    for (sd_id, params) in &msg.structured_data {
        for (name, value) in params {
            put(
                syslog_structured_data_attribute_key(sd_id, name),
                value.clone(),
            );
        }
    }
    attributes
}

/// The attribute a structured-data parameter is kept as (`syslogStructuredDataAttributeKey`):
/// `syslog.structured.<SD-ID>.<name>`, with each character of either but letters, digits,
/// `_`, `.` and `-` made `_` (one for each UTF-16 unit, as JavaScript's replace counts them).
pub fn syslog_structured_data_attribute_key(sd_id: &str, name: &str) -> String {
    let safe = |text: &str| {
        text.chars()
            .flat_map(|c| {
                let kept = c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
                let times = if kept { 1 } else { c.len_utf16() };
                std::iter::repeat_n(if kept { c } else { '_' }, times)
            })
            .collect::<String>()
    };
    format!("syslog.structured.{}.{}", safe(sd_id), safe(name))
}

/// The service a syslog line posted to `/syslog/v1/logs` is stored under, as Node's
/// `resolveServiceName` named it: the `x-oneuptime-service-name` header, else the program that
/// wrote it, else its host, else `Syslog`.
fn syslog_service_name(service_header: Option<&str>, msg: &ParsedSyslogMessage) -> String {
    let trimmed = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    service_header
        .map(str::to_string)
        .or_else(|| trimmed(&msg.app_name))
        .or_else(|| trimmed(&msg.hostname))
        .unwrap_or_else(|| "Syslog".to_string())
}

fn syslog_to_otlp_record(
    msg: &ParsedSyslogMessage,
    reading: &SyslogReading,
    service_header: Option<&str>,
    now_ns: u64,
) -> (String, String, OtlpLogRecord) {
    let time_ns = msg.timestamp.map(datetime_to_unix_nano).unwrap_or(now_ns);
    let normalized = &reading.normalized;
    let severity = effective_syslog_severity(msg, normalized);
    let (sev_text, sev_num) = syslog_severity_to_otel(severity);

    // What the message says goes in first (its vendor's fields, `cef.*`, the event), then the
    // network device it names, and what ingest read of the header over both.
    let mut attributes = normalized.attributes.clone();
    if let Some(found) = &reading.device {
        // The attributes that put a log on its network device's pages.
        attributes.insert(
            "networkDevice.id".to_string(),
            Value::String(found.device.id.to_string()),
        );
        attributes.insert(
            "syslog.matchedBy".to_string(),
            Value::String(found.matched_by.as_str().to_string()),
        );
        if !found.device.name.is_empty() {
            attributes.insert(
                "networkDevice.name".to_string(),
                Value::String(found.device.name.clone()),
            );
        }
    }
    // Node's keys, with the severity the line's priority gives, as its `buildAttributes` did.
    attributes.extend(syslog_message_attributes(msg, msg.severity));
    if let Some(ref h) = msg.hostname {
        attributes.insert("host.name".to_string(), Value::String(h.clone()));
    }
    // Which device an event is about, in words: its name here, else the name it gives itself.
    // Only on what already is a network event: a server's sshd line carries an event's name
    // without being one (see `SyslogReading::with_device`), and must stay that way.
    if network_event_name(&attributes).is_some() {
        let event_device = reading
            .device
            .as_ref()
            .map(|found| found.device.name.clone())
            .filter(|name| !name.is_empty())
            .or_else(|| syslog_event_device(normalized));
        mark_network_event(&mut attributes, event_device.as_deref());
    }
    let attrs: Vec<KeyValue> = attributes
        .into_iter()
        .filter_map(|(key, value)| match value {
            Value::String(text) => Some(kv_str(key, text)),
            _ => None,
        })
        .collect();

    let svc = syslog_service_name(service_header, msg);
    let host = msg.hostname.clone().unwrap_or_default();
    (
        svc,
        host,
        OtlpLogRecord {
            time_unix_nano: time_ns,
            observed_time_unix_nano: now_ns,
            severity_number: i32::from(sev_num),
            severity_text: sev_text.to_string(),
            body: Some(AnyValue::String(msg.message.clone())),
            attributes: attrs,
            dropped_attributes_count: 0,
            flags: 0,
            trace_id: String::new(),
            span_id: String::new(),
            event_name: String::new(),
        },
    )
}

/// Converts a `ParsedSyslogMessage` to a canonical 26-column ClickHouse `LogItemV3` JSON row
/// via `ou_monitor::probe_flow_syslog::syslog_message_to_log_item_v3_row` (`#14428`).
pub fn syslog_to_log_row(project_id: &str, msg: &ParsedSyslogMessage) -> Value {
    let time = msg.timestamp.unwrap_or_else(Utc::now);
    let normalized = normalize_parsed_syslog(msg, None);
    let facility = u8::try_from(msg.facility.unwrap_or(1)).unwrap_or(1);
    let severity =
        u8::try_from(effective_syslog_severity(msg, &normalized).unwrap_or(6)).unwrap_or(6);
    // What the message says goes in first, and what ingest read of the header over it, under
    // Node's keys, with the severity the log is stored with.
    let mut attrs = normalized.attributes.clone();
    attrs.extend(syslog_message_attributes(msg, Some(u16::from(severity))));
    if let Some(ref h) = msg.hostname {
        if !h.is_empty() {
            attrs.insert("host.name".to_string(), Value::String(h.clone()));
        }
    }
    if let Some(ref app) = msg.app_name {
        if !app.is_empty() {
            attrs.insert("service.name".to_string(), Value::String(app.clone()));
        }
    }
    mark_network_event(&mut attrs, syslog_event_device(&normalized).as_deref());

    let parsed_uuid = Uuid::parse_str(project_id.trim()).ok();
    let mut row = syslog_message_to_log_item_v3_row(
        parsed_uuid.unwrap_or_else(Uuid::nil),
        project_id,
        "Service",
        &msg.message,
        facility,
        severity,
        attrs,
        time,
        DEFAULT_SYSLOG_RETENTION_DAYS,
    );
    // Preserve non-UUID synthetic project IDs used in unit tests verbatim.
    if parsed_uuid.is_none() {
        if let Some(obj) = row.as_object_mut() {
            obj.insert(
                "projectId".to_string(),
                Value::String(project_id.to_string()),
            );
        }
    }
    row
}

/// The log severity a syslog severity is stored as (`mapSeverity`): Node's
/// `SYSLOG_TO_OTEL_SEVERITY` for 0 to 7 ([`map_syslog_severity`]), and Unspecified (0) for a
/// line that says none.
fn syslog_severity_to_otel(sev: Option<u16>) -> (&'static str, u8) {
    match sev
        .and_then(|code| u8::try_from(code).ok())
        .filter(|code| *code <= 7)
    {
        Some(code) => {
            let (_, text, number) = map_syslog_severity(code);
            (text, u8::try_from(number).unwrap_or(0))
        }
        None => ("Unspecified", 0),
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
    let now_ns = datetime_to_unix_nano(Utc::now());
    let mut grouped: BTreeMap<(String, String), Vec<OtlpLogRecord>> = BTreeMap::new();
    let mut total = 0usize;
    let mut parsed_lines: Vec<ParsedSyslogMessage> = Vec::new();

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
                parsed_lines.push(parsed);
            }
        }
    } else {
        parsed_lines.extend(text.lines().filter_map(parse_syslog_message));
    }

    // Each line with the network device of the project it names, if the project has it.
    let project_id = Uuid::parse_str(policy.project_id.trim()).ok();
    for parsed in &parsed_lines {
        let reading = read_syslog_message(state.pg_pool.as_ref(), project_id, parsed).await;
        let (svc, host, rec) =
            syslog_to_otlp_record(parsed, &reading, service_name_header(&headers), now_ns);
        grouped.entry((svc, host)).or_default().push(rec);
        total += 1;
    }

    let resource_logs: Vec<ResourceLogs> = grouped
        .into_iter()
        .map(|((svc, host), log_records)| {
            let mut res_attrs = Vec::new();
            if !svc.is_empty() {
                res_attrs.push(kv_str("service.name", svc));
            }
            if !host.is_empty() {
                res_attrs.push(kv_str("host.name", host));
            }
            ResourceLogs {
                resource: (!res_attrs.is_empty()).then_some(OtlpResource {
                    attributes: res_attrs,
                    dropped_attributes_count: 0,
                }),
                scope_logs: vec![ScopeLogs {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-syslog".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    log_records,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }
        })
        .collect();

    if !resource_logs.is_empty() {
        let req = OtlpLogsRequest { resource_logs };
        ingest_otlp_logs(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Refused,
        )
        .await?;
    }
    Ok((StatusCode::OK, Json(json!({ "ingested": total }))).into_response())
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

/// Default TCP port for the MQTT v3.1.1 broker (`MQTT_INGEST_PORT`).
pub const DEFAULT_MQTT_INGEST_PORT: u16 = 1883;

/// Configuration for the standalone MQTT TCP server (`1883`), read from registered
/// environment settings (`MQTT_INGEST_ENABLED`, `MQTT_INGEST_PORT`, `MQTT_MAX_CONNECTIONS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MqttTcpConfig {
    /// Whether the MQTT TCP broker should bind and accept connections (`MQTT_INGEST_ENABLED`, default `true`).
    pub enabled: bool,
    /// Bind host (default `"0.0.0.0"`).
    pub bind_host: String,
    /// TCP port (`MQTT_INGEST_PORT`, default `1883`).
    pub port: u16,
    /// Maximum concurrent MQTT connections (`MQTT_MAX_CONNECTIONS`, default `10_000`).
    pub max_connections: usize,
}

impl Default for MqttTcpConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bind_host: "0.0.0.0".to_string(),
            port: DEFAULT_MQTT_INGEST_PORT,
            max_connections: DEFAULT_MQTT_MAX_CONNECTIONS,
        }
    }
}

impl MqttTcpConfig {
    /// Reads MQTT TCP server configuration from registered environment variables.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let enabled = env.parse_bool("MQTT_INGEST_ENABLED", true, false, &mut warnings);
        let port_i64 = env.parse_int(
            "MQTT_INGEST_PORT",
            i64::from(DEFAULT_MQTT_INGEST_PORT),
            Some(1),
            Some(65_535),
            &mut warnings,
        );
        let port = u16::try_from(port_i64).unwrap_or(DEFAULT_MQTT_INGEST_PORT);
        let max_conn_i64 = env.parse_int(
            "MQTT_MAX_CONNECTIONS",
            i64::try_from(DEFAULT_MQTT_MAX_CONNECTIONS).unwrap_or(10_000),
            Some(1),
            None,
            &mut warnings,
        );
        let max_connections = usize::try_from(max_conn_i64)
            .unwrap_or(DEFAULT_MQTT_MAX_CONNECTIONS)
            .max(1);
        for warning in &warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
        Self {
            enabled,
            bind_host: "0.0.0.0".to_string(),
            port,
            max_connections,
        }
    }
}

/// Handle to a running MQTT TCP server spawned via [`MqttBroker::spawn_tcp_server`].
#[derive(Debug)]
pub struct MqttTcpServerHandle {
    local_addr: SocketAddr,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    join: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl MqttTcpServerHandle {
    /// Returns the socket address the MQTT TCP listener bound to.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Gracefully stops the MQTT TCP listener and awaits task exit.
    pub async fn shutdown(mut self) -> std::io::Result<()> {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        self.join
            .await
            .map_err(|e| std::io::Error::other(e.to_string()))?
    }
}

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
    /// PUBLISH packet (QoS 0, QoS 1, or QoS 2).
    Publish {
        /// Topic string.
        topic: String,
        /// QoS level (0, 1, or 2).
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
    /// PUBREC packet for QoS 2 (step 1 broker ack).
    PubRec {
        /// Received packet ID.
        packet_id: u16,
    },
    /// PUBREL packet for QoS 2 (step 2 client release).
    PubRel {
        /// Released packet ID.
        packet_id: u16,
    },
    /// PUBCOMP packet for QoS 2 (step 3 broker completion).
    PubComp {
        /// Completed packet ID.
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
            Self::PubRec { packet_id } => f
                .debug_struct("PubRec")
                .field("packet_id", packet_id)
                .finish(),
            Self::PubRel { packet_id } => f
                .debug_struct("PubRel")
                .field("packet_id", packet_id)
                .finish(),
            Self::PubComp { packet_id } => f
                .debug_struct("PubComp")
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
            Self::PubRec { packet_id } => {
                let [hi, lo] = packet_id.to_be_bytes();
                vec![0x50, 0x02, hi, lo]
            }
            Self::PubRel { packet_id } => {
                let [hi, lo] = packet_id.to_be_bytes();
                vec![0x62, 0x02, hi, lo]
            }
            Self::PubComp { packet_id } => {
                let [hi, lo] = packet_id.to_be_bytes();
                vec![0x70, 0x02, hi, lo]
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
            5 => {
                if body.len() < 2 {
                    return Err("truncated PUBREC".to_string());
                }
                Self::PubRec {
                    packet_id: u16::from_be_bytes([body[0], body[1]]),
                }
            }
            6 => {
                if body.len() < 2 {
                    return Err("truncated PUBREL".to_string());
                }
                Self::PubRel {
                    packet_id: u16::from_be_bytes([body[0], body[1]]),
                }
            }
            7 => {
                if body.len() < 2 {
                    return Err("truncated PUBCOMP".to_string());
                }
                Self::PubComp {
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
    otlp_service: Option<Arc<OtlpIngestService>>,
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
/// A client counted in `oneuptime.telemetry.mqtt.active_connections` from its accepted CONNECT
/// until its connection ends, as Node counted it (aedes' `clientReady` and `clientDisconnect`).
#[derive(Debug, Default)]
struct ReadyClient(bool);

impl ReadyClient {
    /// The client's CONNECT was accepted, if `auth` says so: counted once.
    fn note(&mut self, auth: &Option<MqttSessionAuth>) {
        if auth.is_some() && !self.0 {
            self.0 = true;
            telemetry_ingest::MQTT_ACTIVE_CONNECTIONS.add(1.0, &[]);
        }
    }
}

impl Drop for ReadyClient {
    fn drop(&mut self) {
        if self.0 {
            telemetry_ingest::MQTT_ACTIVE_CONNECTIONS.add(-1.0, &[]);
        }
    }
}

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
            otlp_service: None,
            max_connections: max_connections.max(1),
            active_connections: AtomicUsize::new(0),
        }
    }

    /// Attaches the production [`OtlpIngestService`] so MQTT publishes execute the full
    /// OTLP metric pipeline (fleet/service resolution, retention, metric rules, WAL).
    pub fn with_otlp_service(mut self, service: Arc<OtlpIngestService>) -> Self {
        self.otlp_service = Some(service);
        self
    }

    /// Binds and spawns the standalone MQTT v3.1.1 TCP server (`1883` by default)
    /// when `config.enabled` is `true`. Returns `Ok(None)` when disabled.
    pub async fn spawn_tcp_server(
        self: Arc<Self>,
        config: &MqttTcpConfig,
    ) -> std::io::Result<Option<MqttTcpServerHandle>> {
        if !config.enabled {
            return Ok(None);
        }
        let bind_addr = format!("{}:{}", config.bind_host, config.port);
        let listener = TcpListener::bind(&bind_addr).await?;
        let local_addr = listener.local_addr()?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let broker = Arc::clone(&self);
        let join = tokio::spawn(async move { broker.serve_tcp(listener, rx).await });
        Ok(Some(MqttTcpServerHandle {
            local_addr,
            shutdown_tx: Some(tx),
            join,
        }))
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
        // Each publish is a request taken in, as Node counted it
        // (`IngestRequestMetrics.recordProtocolIngest`): one MQTT cannot refuse is rejected.
        let started = Instant::now();
        let counted = |outcome: &str| {
            telemetry_ingest::record_request(
                IngestRoute::new("metrics", TelemetryIngestSurface::Mqtt.as_slug()),
                outcome,
                started.elapsed().as_secs_f64() * 1000.0,
                payload.len() as u64,
            );
        };

        let (project_id, source_id, allowed_scope) = match auth {
            MqttSessionAuth::ServerKey {
                project_id, key_id, ..
            } => (project_id.as_str(), key_id.as_str(), None),
            MqttSessionAuth::Device {
                project_id,
                credential_id,
                fleet_name,
                external_id,
                ..
            } => (
                project_id.as_str(),
                credential_id.as_str(),
                Some((fleet_name.as_str(), external_id.as_str())),
            ),
        };

        let parts: Vec<&str> = topic.split('/').collect();
        let stored_fleet = if let Some((fleet, device)) = allowed_scope {
            // Must publish under `oneuptime/<fleet>/<device>/...`
            if parts.len() < 4
                || parts[0] != "oneuptime"
                || !parts[1].eq_ignore_ascii_case(fleet)
                || parts[2] != device
            {
                // Drop out-of-scope publish without disconnecting (no MQTT NACK)
                counted("rejected");
                return true;
            }
            Some(fleet)
        } else {
            None
        };

        let otlp_req = mqtt_payload_to_otlp_metrics(topic, payload, stored_fleet, Utc::now());
        if otlp_req.resource_metrics.is_empty() {
            // Nothing to read in it: dropped, as MQTT has no NACK.
            counted("rejected");
            return true;
        }
        let taken = ingest_otlp_metrics_raw(
            self.ingest_buffer.as_ref(),
            self.otlp_service.as_deref(),
            project_id,
            source_id,
            None,
            &otlp_req,
            false,
            payload.len() as u64,
        )
        .await
        .is_ok();
        counted(if taken { "accepted" } else { "error" });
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

    #[allow(clippy::too_many_arguments)]
    async fn process_session_packet(
        &self,
        pkt: MqttPacket,
        over_limit: bool,
        auth: &mut Option<MqttSessionAuth>,
        will: &mut Option<(String, Vec<u8>)>,
        suppress_will: &mut bool,
        keep_alive_secs: &mut u16,
        qos2_inflight: &mut HashSet<u16>,
    ) -> (Option<MqttPacket>, bool) {
        match pkt {
            MqttPacket::Connect {
                username,
                password,
                will: w,
                keep_alive,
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
                        *keep_alive_secs = keep_alive;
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
                if qos == 2 {
                    let Some(pid) = packet_id else {
                        return (None, true);
                    };
                    // Exactly-once delivery: ingest only on first receipt of packet_id
                    if qos2_inflight.insert(pid)
                        && !self.ingest_publish(ctx, &topic, &payload).await
                    {
                        qos2_inflight.remove(&pid);
                        *suppress_will = true;
                        return (None, true);
                    }
                    return (Some(MqttPacket::PubRec { packet_id: pid }), false);
                }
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
            MqttPacket::PubRel { packet_id } => {
                if auth.is_none() {
                    return (None, true);
                }
                qos2_inflight.remove(&packet_id);
                (Some(MqttPacket::PubComp { packet_id }), false)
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
        let mut keep_alive_secs: u16 = 0;
        let mut qos2_inflight: HashSet<u16> = HashSet::new();
        let mut ready = ReadyClient::default();

        'session: loop {
            // MQTT v3.1.1 §3.1.2.10: disconnect idle clients after 1.5 * keep_alive seconds.
            let n = if keep_alive_secs > 0 {
                let idle_limit = Duration::from_millis(u64::from(keep_alive_secs) * 1500);
                match tokio::time::timeout(idle_limit, stream.read(&mut chunk)).await {
                    Ok(res) => res?,
                    Err(_) => break 'session,
                }
            } else {
                stream.read(&mut chunk).await?
            };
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
                                &mut keep_alive_secs,
                                &mut qos2_inflight,
                            )
                            .await;
                        ready.note(&auth);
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
        let mut keep_alive_secs: u16 = 0;
        let mut qos2_inflight: HashSet<u16> = HashSet::new();
        let mut buf = Vec::new();
        let mut ready = ReadyClient::default();

        'ws: loop {
            let next_msg = if keep_alive_secs > 0 {
                let idle_limit = Duration::from_millis(u64::from(keep_alive_secs) * 1500);
                match tokio::time::timeout(idle_limit, ws.recv()).await {
                    Ok(opt) => opt,
                    Err(_) => break 'ws,
                }
            } else {
                ws.recv().await
            };
            let Some(Ok(msg)) = next_msg else {
                break 'ws;
            };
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
                                &mut keep_alive_secs,
                                &mut qos2_inflight,
                            )
                            .await;
                        ready.note(&auth);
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
    let mut otlp_metrics_batches: Vec<ResourceMetrics> = Vec::new();
    let mut json_metrics: Vec<OtlpMetric> = Vec::new();
    let mut log_records: Vec<OtlpLogRecord> = Vec::new();
    let now = Utc::now();
    let now_ns = datetime_to_unix_nano(now);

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

        // CloudWatch Metric Streams `opentelemetry1.0` length-delimited binary protobuf
        if is_metrics {
            if let Some((otlp_req, ns_list, acct)) = try_decode_firehose_otlp10_metrics(&rec_bytes)
            {
                if seen_account_id.is_empty() && !acct.is_empty() {
                    seen_account_id = acct;
                }
                for ns in ns_list {
                    if !seen_namespaces.iter().any(|n| n == &ns) {
                        seen_namespaces.push(ns);
                    }
                }
                otlp_metrics_batches.extend(otlp_req.resource_metrics);
                continue;
            }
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
                    let log_stream = val.get("logStream").and_then(Value::as_str).unwrap_or("");
                    if !log_group.is_empty() && !seen_log_groups.iter().any(|g| g == log_group) {
                        seen_log_groups.push(log_group.to_string());
                    }
                    for ev in events {
                        log_records.push(cloudwatch_log_event_to_otlp(
                            ev,
                            log_group,
                            log_stream,
                            &seen_account_id,
                            &seen_region,
                            now_ns,
                        ));
                    }
                } else if is_metrics {
                    if let Some(ns) = val.get("namespace").and_then(Value::as_str) {
                        if !ns.is_empty() && !seen_namespaces.iter().any(|n| n == ns) {
                            seen_namespaces.push(ns.to_string());
                        }
                    }
                    if let Some(metric) =
                        cloudwatch_json_metric_to_otlp(&val, &seen_account_id, &seen_region, now_ns)
                    {
                        json_metrics.push(metric);
                    }
                } else {
                    let (_, _, rec) = fluent_record_to_otlp_log(val, now_ns);
                    log_records.push(rec);
                }
            } else if !is_metrics {
                log_records.push(OtlpLogRecord {
                    time_unix_nano: now_ns,
                    observed_time_unix_nano: now_ns,
                    severity_number: 9,
                    severity_text: "Information".to_string(),
                    body: Some(AnyValue::String(line.to_string())),
                    attributes: vec![kv_str("cloud.provider", "aws")],
                    dropped_attributes_count: 0,
                    flags: 0,
                    trace_id: String::new(),
                    span_id: String::new(),
                    event_name: String::new(),
                });
            }
        }
    }

    if !json_metrics.is_empty() {
        let mut res_attrs = vec![kv_str("cloud.provider", "aws")];
        if !service_name.is_empty() {
            res_attrs.push(kv_str("service.name", &service_name));
        }
        if !seen_account_id.is_empty() {
            res_attrs.push(kv_str("cloud.account.id", &seen_account_id));
        }
        if !seen_region.is_empty() {
            res_attrs.push(kv_str("cloud.region", &seen_region));
        }
        otlp_metrics_batches.push(ResourceMetrics {
            resource: Some(OtlpResource {
                attributes: res_attrs,
                dropped_attributes_count: 0,
            }),
            scope_metrics: vec![ScopeMetrics {
                scope: Some(InstrumentationScope {
                    name: "oneuptime-aws-firehose".to_string(),
                    ..InstrumentationScope::default()
                }),
                metrics: json_metrics,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        });
    }

    if !otlp_metrics_batches.is_empty() {
        let req = OtlpMetricsRequest {
            resource_metrics: otlp_metrics_batches,
        };
        if let Err(err) = ingest_otlp_metrics_raw(
            state.ingest_buffer.as_ref(),
            state.otlp_service.as_deref(),
            &conn.project_id,
            &conn.connection_id,
            (!service_name.is_empty()).then_some(service_name.as_str()),
            &req,
            false,
            total_decoded as u64,
        )
        .await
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
    if !log_records.is_empty() {
        let req = wrap_scope_logs(
            "oneuptime-aws-firehose",
            (!service_name.is_empty()).then_some(service_name.as_str()),
            log_records,
        );
        if let Err(err) = ingest_otlp_logs_raw(
            &state,
            &conn.project_id,
            &conn.connection_id,
            (!service_name.is_empty()).then_some(service_name.as_str()),
            &req,
            total_decoded as u64,
        )
        .await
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

    let now_ns = datetime_to_unix_nano(Utc::now());
    let mut attrs: Vec<KeyValue> = envelope
        .message
        .attributes
        .into_iter()
        .map(|(k, v)| kv_str(k, v))
        .collect();
    attrs.push(kv_str("cloud.provider", "gcp"));
    let sub_project = read_gcp_subscription_project(envelope.subscription.as_deref());
    if let Some(sub) = envelope.subscription {
        attrs.push(kv_str("gcp.pubsub.subscription", sub));
    }

    let mut gcp_project = sub_project;
    let mut gcp_region = String::new();
    let mut gcp_log_id = String::new();

    let otlp_rec = match serde_json::from_slice::<Value>(&decoded_data) {
        Ok(Value::Object(obj)) => {
            let raw_sev = obj
                .get("severity")
                .and_then(Value::as_str)
                .unwrap_or("INFO");
            let sev_num = {
                let n = log_severity_number_from_text(raw_sev);
                if n > 0 {
                    n
                } else {
                    9
                }
            };
            if let Some(log_name) = obj.get("logName").and_then(Value::as_str) {
                attrs.push(kv_str("gcp.log_name", log_name));
                if let Some((_, id)) = log_name.rsplit_once("/logs/") {
                    gcp_log_id = id.to_string();
                }
            }
            if let Some(insert_id) = obj.get("insertId").and_then(Value::as_str) {
                attrs.push(kv_str("gcp.insert_id", insert_id));
            }
            if let Some(labels) = obj.get("labels").and_then(Value::as_object) {
                for (k, v) in labels {
                    attrs.push(kv_str(format!("gcp.label.{k}"), json_value_to_string(v)));
                }
            }
            if let Some(http_req) = obj.get("httpRequest").and_then(Value::as_object) {
                for (k, v) in http_req {
                    attrs.push(kv_str(format!("http.{k}"), json_value_to_string(v)));
                }
            }
            if let Some(resource) = obj.get("resource").and_then(Value::as_object) {
                if let Some(rtype) = resource.get("type").and_then(Value::as_str) {
                    attrs.push(kv_str("gcp.resource.type", rtype));
                }
                if let Some(labels) = resource.get("labels").and_then(Value::as_object) {
                    for (k, v) in labels {
                        attrs.push(kv_str(format!("gcp.resource.{k}"), json_value_to_string(v)));
                    }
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
            let trace_id = obj
                .get("trace")
                .and_then(Value::as_str)
                .and_then(|t| t.rsplit_once("/traces/").map(|(_, id)| id).or(Some(t)))
                .and_then(|s| crate::compatible_decoders::normalize_hex_id(s, 32))
                .unwrap_or_default();
            let span_id = obj
                .get("spanId")
                .and_then(Value::as_str)
                .and_then(|s| crate::compatible_decoders::normalize_hex_id(s, 16))
                .unwrap_or_default();
            let text_payload = obj
                .get("textPayload")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .or_else(|| obj.get("jsonPayload").map(ToString::to_string))
                .or_else(|| obj.get("protoPayload").map(ToString::to_string))
                .unwrap_or_else(|| Value::Object(obj.clone()).to_string());
            let time_ns = parse_flexible_timestamp_ns(
                obj.get("timestamp").or_else(|| obj.get("receiveTimestamp")),
                now_ns,
            );
            OtlpLogRecord {
                time_unix_nano: time_ns,
                observed_time_unix_nano: now_ns,
                severity_number: sev_num,
                severity_text: canonical_severity_text_for_number(sev_num).to_string(),
                body: Some(AnyValue::String(text_payload)),
                attributes: attrs,
                dropped_attributes_count: 0,
                flags: 0,
                trace_id,
                span_id,
                event_name: String::new(),
            }
        }
        _ => OtlpLogRecord {
            time_unix_nano: now_ns,
            observed_time_unix_nano: now_ns,
            severity_number: 9,
            severity_text: "Information".to_string(),
            body: Some(AnyValue::String(
                String::from_utf8_lossy(&decoded_data).into_owned(),
            )),
            attributes: attrs,
            dropped_attributes_count: 0,
            flags: 0,
            trace_id: String::new(),
            span_id: String::new(),
            event_name: String::new(),
        },
    };

    let req = wrap_scope_logs(
        "oneuptime-gcp-pubsub",
        (!service_name.is_empty()).then_some(service_name.as_str()),
        vec![otlp_rec],
    );
    if ingest_otlp_logs_raw(
        &state,
        &conn.project_id,
        &conn.connection_id,
        (!service_name.is_empty()).then_some(service_name.as_str()),
        &req,
        decoded_data.len() as u64,
    )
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

    /// Processes a batch of raw Event Hubs event payloads for `project_id`, counted as one
    /// request taken in, as Node counted each delivery (`AzureEventHubsIngestService.deliver`).
    pub async fn process_records(
        &self,
        project_id: &str,
        raw_events: &[&[u8]],
    ) -> Result<AzureEventHubsBatchSummary, WireCodecError> {
        let started = Instant::now();
        let processed = self.process_records_uncounted(project_id, raw_events).await;
        telemetry_ingest::record_request(
            IngestRoute::new("logs", "azure-event-hubs"),
            if processed.is_ok() {
                "accepted"
            } else {
                "error"
            },
            started.elapsed().as_secs_f64() * 1000.0,
            raw_events.iter().map(|event| event.len() as u64).sum(),
        );
        processed
    }

    async fn process_records_uncounted(
        &self,
        project_id: &str,
        raw_events: &[&[u8]],
    ) -> Result<AzureEventHubsBatchSummary, WireCodecError> {
        let now = Utc::now();
        let now_ns = datetime_to_unix_nano(now);
        let mut log_records = Vec::new();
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
                let time_ns = parse_flexible_timestamp_ns(obj.get("time"), now_ns);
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
                    metrics.push(OtlpMetric {
                        name: metric_name.to_string(),
                        description: String::new(),
                        unit: String::new(),
                        data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                            attributes: vec![
                                kv_str("cloud.provider", "azure"),
                                kv_str("cloud.resource_id", resource_id),
                            ],
                            start_time_unix_nano: 0,
                            time_unix_nano: time_ns,
                            value: Some(NumberValue::Double(val)),
                            exemplars: Vec::new(),
                            flags: 0,
                        }]),
                    });
                } else {
                    let raw_sev = obj.get("level").and_then(Value::as_str).unwrap_or("INFO");
                    let sev_num = {
                        let n = log_severity_number_from_text(raw_sev);
                        if n > 0 {
                            n
                        } else {
                            9
                        }
                    };
                    let body = obj
                        .get("resultDescription")
                        .or_else(|| obj.get("operationName"))
                        .or_else(|| obj.get("category"))
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| item.to_string());
                    let mut attrs = vec![
                        kv_str("cloud.provider", "azure"),
                        kv_str("cloud.resource_id", resource_id),
                    ];
                    if let Some(cat) = obj.get("category").and_then(Value::as_str) {
                        attrs.push(kv_str("azure.category", cat));
                    }
                    if let Some(op) = obj.get("operationName").and_then(Value::as_str) {
                        attrs.push(kv_str("azure.operation_name", op));
                    }
                    log_records.push(OtlpLogRecord {
                        time_unix_nano: time_ns,
                        observed_time_unix_nano: now_ns,
                        severity_number: sev_num,
                        severity_text: canonical_severity_text_for_number(sev_num).to_string(),
                        body: Some(AnyValue::String(body)),
                        attributes: attrs,
                        dropped_attributes_count: 0,
                        flags: 0,
                        trace_id: String::new(),
                        span_id: String::new(),
                        event_name: String::new(),
                    });
                }
            }
        }

        let logs_req = wrap_scope_logs("oneuptime-azure-event-hubs", None, log_records);
        let log_rows = materialize_otlp_logs_to_json(project_id, &logs_req, None, None, now);
        let metrics_req = if metrics.is_empty() {
            OtlpMetricsRequest::default()
        } else {
            OtlpMetricsRequest {
                resource_metrics: vec![ResourceMetrics {
                    resource: Some(OtlpResource {
                        attributes: vec![kv_str("cloud.provider", "azure")],
                        dropped_attributes_count: 0,
                    }),
                    scope_metrics: vec![ScopeMetrics {
                        scope: Some(InstrumentationScope {
                            name: "oneuptime-azure-event-hubs".to_string(),
                            ..InstrumentationScope::default()
                        }),
                        metrics,
                        schema_url: String::new(),
                    }],
                    schema_url: String::new(),
                }],
            }
        };
        let metric_rows =
            materialize_otlp_metrics_to_json(project_id, &metrics_req, None, None, now, false);

        write_ch_rows(self.buffer.as_ref(), "LogItemV3", &log_rows).await?;
        write_ch_rows(self.buffer.as_ref(), "MetricItemV3", &metric_rows).await?;
        Ok(AzureEventHubsBatchSummary {
            logs_written: log_rows.len(),
            metrics_written: metric_rows.len(),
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

    let now_ns = datetime_to_unix_nano(Utc::now());
    let mut grouped: BTreeMap<String, Vec<OtlpLogRecord>> = BTreeMap::new();
    let total = entries.len();
    for entry in entries {
        let project_name = entry
            .get("projectName")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let (svc_from_rec, _, mut rec) = fluent_record_to_otlp_log(entry, now_ns);
        rec.attributes.push(kv_str("vercel.log_drain", "true"));
        let svc = if !project_name.is_empty() {
            project_name
        } else {
            svc_from_rec
        };
        grouped.entry(svc).or_default().push(rec);
    }

    let resource_logs: Vec<ResourceLogs> = grouped
        .into_iter()
        .map(|(svc, log_records)| ResourceLogs {
            resource: (!svc.is_empty()).then_some(OtlpResource {
                attributes: vec![kv_str("service.name", svc)],
                dropped_attributes_count: 0,
            }),
            scope_logs: vec![ScopeLogs {
                scope: Some(InstrumentationScope {
                    name: "oneuptime-vercel-log-drain".to_string(),
                    ..InstrumentationScope::default()
                }),
                log_records,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        })
        .collect();
    if !resource_logs.is_empty() {
        let req = OtlpLogsRequest { resource_logs };
        ingest_otlp_logs(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Refused,
        )
        .await?;
    }

    Ok((StatusCode::OK, Json(json!({ "ingested": total }))).into_response())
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

    let (otlp_profiles, sample_count) = decode_pyroscope_payload_to_otlp(
        &app_name,
        spy,
        format,
        &[],
        &raw_profile,
        LARGE_BODY_LIMIT,
        Utc::now(),
    )
    .map_err(|msg| json_refusal(StatusCode::BAD_REQUEST, msg))?;

    ingest_otlp_profiles(
        &state,
        &policy,
        &headers,
        &otlp_profiles,
        raw_profile.len() as u64,
        OverBudget::Refused,
    )
    .await?;

    Ok((StatusCode::OK, Json(json!({ "samples": sample_count }))).into_response())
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

    let now = Utc::now();
    for (svc_name, extra_labels, raw_profile) in series_profiles {
        if let Ok((otlp_req, _)) = decode_pyroscope_payload_to_otlp(
            &svc_name,
            "pyroscope-push",
            "",
            &extra_labels,
            &raw_profile,
            LARGE_BODY_LIMIT,
            now,
        ) {
            ingest_otlp_profiles(
                &state,
                &policy,
                &headers,
                &otlp_req,
                raw_profile.len() as u64,
                OverBudget::Refused,
            )
            .await?;
        }
    }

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

type PyroscopePushItem = (String, Vec<(String, String)>, Vec<u8>);

fn parse_pyroscope_push_json(bytes: &[u8]) -> Result<Vec<PyroscopePushItem>, String> {
    let val: Value =
        serde_json::from_slice(bytes).map_err(|_| "invalid Connect JSON push".to_string())?;
    let mut out = Vec::new();
    if let Some(series) = val.get("series").and_then(Value::as_array) {
        for s in series {
            let mut svc = "unknown-service".to_string();
            let mut extra = Vec::new();
            if let Some(labels) = s.get("labels").and_then(Value::as_array) {
                for l in labels {
                    let Some(k) = l.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(v) = l.get("value").and_then(Value::as_str) else {
                        continue;
                    };
                    if k == "service_name" || k == "app_name" {
                        svc = v.to_string();
                    } else {
                        extra.push((k.to_string(), v.to_string()));
                    }
                }
            }
            if let Some(samples) = s.get("samples").and_then(Value::as_array) {
                for samp in samples {
                    if let Some(b64) = samp.get("rawProfile").and_then(Value::as_str) {
                        if let Ok(raw) = BASE64_STD.decode(b64) {
                            out.push((svc.clone(), extra.clone(), raw));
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
fn parse_pyroscope_push_proto(bytes: &[u8]) -> Result<Vec<PyroscopePushItem>, String> {
    parse_pyroscope_push_proto_wire(bytes).map_err(|e| e.to_string())
}

fn parse_pyroscope_push_proto_wire(bytes: &[u8]) -> Result<Vec<PyroscopePushItem>, WireCodecError> {
    let mut reader = ProtoReader::new(bytes);
    let mut out = Vec::new();
    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        if field == 1 && wt == 2 {
            let mut series = reader.read_submessage()?;
            let mut svc = "unknown-service".to_string();
            let mut extra = Vec::new();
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
                        } else if !k.is_empty() {
                            extra.push((k, v));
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
                out.push((svc.clone(), extra.clone(), raw));
            }
        } else {
            reader.skip_field(wt)?;
        }
    }
    Ok(out)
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

    let candidates = match val {
        Value::Array(_) | Value::Object(_) => extract_change_event_entries(&val),
        _ => {
            return Err(json_refusal(
                StatusCode::BAD_REQUEST,
                "Expected JSON object or array of change events.",
            ))
        }
    };

    // `ChangeEventsIngestService.ingestChangeEvents`: at most 100 events, none is refused.
    let candidates: Vec<_> = candidates
        .into_iter()
        .take(MAX_CHANGE_EVENTS_PER_REQUEST)
        .collect();
    if candidates.is_empty() {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "No change events found in request body. Send { \"events\": [ { \"title\": \"...\" } ] }.",
        ));
    }

    let header_service = header_str(&headers, "x-oneuptime-service-name");
    let now = Utc::now();
    let mut rows = Vec::new();
    let mut skipped = 0usize;
    // Each service a batch names is found (or created) once, as Node's
    // `telemetryServiceFromName`: the event is filed under it, kept as long as its metrics.
    let mut services: HashMap<String, (ChangeEventEntityRef, i64)> = HashMap::new();

    for ev in candidates {
        let Some(parsed) = parse_change_event_entry(ev) else {
            skipped += 1;
            continue;
        };
        let service_name = resolve_change_event_service_name(
            ev,
            header_service,
            policy.pinned_service_name.as_deref(),
        );
        let (entity, retention_days) = if service_name.is_empty() {
            // A serviceless event is a project-wide marker, with the flat default retention.
            (None, DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS)
        } else {
            let filed = match services.get(&service_name) {
                Some(filed) => filed.clone(),
                None => {
                    let filed =
                        change_event_service(&state, &policy.project_id, &service_name).await?;
                    services.insert(service_name.clone(), filed.clone());
                    filed
                }
            };
            (Some(filed.0), filed.1)
        };
        let mut sys_attrs = BTreeMap::new();
        sys_attrs.insert("oneuptime.change.source".to_string(), "api".to_string());
        let db_row = build_change_event_db_row(
            &parsed,
            &policy.project_id,
            entity.as_ref(),
            retention_days,
            Some(&sys_attrs),
            now,
        );
        rows.push(db_row);
    }

    if rows.is_empty() {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "No valid change events in request body \u{2014} every entry needs a non-empty title.",
        ));
    }

    write_rows_http(state.ingest_buffer.as_ref(), "ChangeEventV1", &rows).await?;

    Ok((
        StatusCode::OK,
        Json(json!({ "ingested": rows.len(), "skipped": skipped })),
    )
        .into_response())
}

/// The service `service_name` names in `project_id`, found or created as the OTLP ingest
/// files telemetry, and how many days its change events are kept: its metrics' retention
/// (`resolveTelemetryRetentionInDays` with the `metrics` pillar). An ingest wired without the
/// OTLP service cannot file the event under a service, and refuses it rather than store it
/// on none.
async fn change_event_service(
    state: &TelemetryState,
    project_id: &str,
    service_name: &str,
) -> Result<(ChangeEventEntityRef, i64), Response> {
    let Some(otlp) = state.otlp_service.as_deref() else {
        tracing::error!("change events name a service, but this ingest has no service resolver");
        return Err(unexplained_refusal_response(None));
    };
    let resolution = otlp
        .service_resolver
        .resolve_service(project_id, service_name)
        .await
        .map_err(|error| {
            tracing::error!(%error, "could not file a change event under its service");
            unexplained_refusal_response(None)
        })?;
    let config = otlp
        .pipeline_config
        .get_project_config(project_id, BudgetSignal::Metrics)
        .await;
    let retention_days = resolve_telemetry_retention_days(
        TelemetryPillar::Metrics,
        None,
        resolution.telemetry_retention_config.as_ref(),
        resolution.retain_telemetry_data_for_days,
        config.project_retention_config.as_ref(),
        (config.retention_days > 0).then_some(config.retention_days),
        config.max_retention_days,
    );
    Ok((
        ChangeEventEntityRef {
            primary_entity_id: resolution.service_id,
            primary_entity_type: "Service".to_string(),
        },
        retention_days,
    ))
}

#[derive(Debug, Deserialize, Default)]
struct SecurityEventQuery {
    format: Option<String>,
    /// The connection the alerts belong to (`PUSHED_CONNECTION_QUERY_PARAM`).
    connection: Option<String>,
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
    let counted = count_batch(
        budget_gate(&state),
        &policy.project_id,
        &policy.id,
        BudgetSignal::SecurityEvents,
        decoded.len() as u64,
        OverBudget::Refused,
    )
    .await?;
    let explicit_format_raw = query
        .format
        .as_deref()
        .or_else(|| header_str(&headers, "x-oneuptime-security-event-format"));
    let explicit_format = explicit_format_raw.and_then(SecurityEventFormat::parse);

    let val: Value = match serde_json::from_slice(&decoded) {
        Ok(v) => v,
        Err(_) => {
            let text = String::from_utf8_lossy(&decoded);
            let trimmed = text.trim();
            let is_line_dialect = matches!(
                explicit_format,
                Some(SecurityEventFormat::Cef | SecurityEventFormat::Leef)
            ) || trimmed.starts_with("CEF:")
                || trimmed.starts_with("LEEF:");
            if is_line_dialect && !trimmed.is_empty() {
                Value::String(trimmed.to_string())
            } else {
                return Err(json_refusal(
                    StatusCode::BAD_REQUEST,
                    "Security events body must be valid JSON.",
                ));
            }
        }
    };

    let items = extract_security_events_from_body(&val)
        .map_err(|msg| json_refusal(StatusCode::BAD_REQUEST, msg))?;

    // Alerts a product sends through its connection are kept as its poll would keep them, and
    // open its cases (`PushedConnectionAlerts`): a connection that is none of the project's that
    // receives alerts is refused, with what to do.
    let connection_id = requested_connection_id(query.connection.as_deref(), &headers);
    if !connection_id.is_empty() {
        if let (Some(pushed), Ok(project)) = (
            state.pushed_alerts.clone(),
            Uuid::parse_str(&policy.project_id),
        ) {
            let charge = counted.and_then(|counted| counted.charge);
            return receive_pushed_alerts(
                &state,
                pushed.as_ref(),
                (project, connection_id),
                &items,
                explicit_format,
                charge,
            )
            .await;
        }
    }

    let now_ms = Utc::now().timestamp_millis();
    let rows: Vec<Value> = items
        .into_iter()
        .map(|ev| {
            normalize_security_event(
                &policy.project_id,
                &policy.project_id,
                &ev,
                explicit_format,
                DEFAULT_SECURITY_EVENT_RETENTION_DAYS,
                Some(now_ms),
            )
            .to_clickhouse_json()
        })
        .collect();

    let written = write_rows_http(state.ingest_buffer.as_ref(), "SecurityEventItemV1", &rows).await;
    // Counted at the rows it stored, as Security Events usage is; a batch that
    // could not be stored, and is sent again, counts nothing.
    if let (Some(gate), Some(charge)) = (
        budget_gate(&state),
        counted.and_then(|counted| counted.charge),
    ) {
        let stored_bytes = if written.is_ok() {
            rows.iter().map(estimate_row_bytes).sum::<u64>()
        } else {
            0
        };
        gate.settle_charge(&charge, stored_bytes).await;
    }
    written?;

    // The rules that run in real time judge them once they can be read.
    if let (Some(pool), Ok(project)) = (&state.pg_pool, Uuid::parse_str(&policy.project_id)) {
        ou_security_rules::real_time::screen(pool, project, &rows).await;
    }

    Ok((StatusCode::OK, Json(json!({ "ingested": rows.len() }))).into_response())
}

/// Hands a request's alerts to the project's connection `connection_id` names, and counts what it
/// stored toward the project's budget: nothing when the connection is refused or the alerts could
/// not be stored, which the sender sends again.
async fn receive_pushed_alerts(
    state: &TelemetryState,
    pushed: &dyn PushedConnectionAlerts,
    (project, connection_id): (Uuid, &str),
    items: &[Value],
    explicit_format: Option<SecurityEventFormat>,
    charge: Option<BudgetCharge>,
) -> Result<Response, Response> {
    let connection = match pushed.find_connection(project, connection_id).await {
        Ok(connection) => connection,
        Err(refusal) => {
            settle_pushed(state, charge.as_ref(), 0).await;
            return Err(match refusal {
                PushedConnectionRefusal::Refused(message) => {
                    json_refusal(StatusCode::BAD_REQUEST, message)
                }
                PushedConnectionRefusal::Unavailable(message) => {
                    json_refusal_with_retry_after(StatusCode::SERVICE_UNAVAILABLE, message, 5)
                }
            });
        }
    };
    let format = explicit_format.or(connection.format);
    match pushed.receive(project, &connection, items, format).await {
        Ok(stored) => {
            let stored_bytes = stored.rows.iter().map(estimate_row_bytes).sum::<u64>();
            settle_pushed(state, charge.as_ref(), stored_bytes).await;
            Ok((
                StatusCode::OK,
                Json(json!({ "ingested": stored.rows.len() })),
            )
                .into_response())
        }
        Err(message) => {
            settle_pushed(state, charge.as_ref(), 0).await;
            Err(json_refusal_with_retry_after(
                StatusCode::SERVICE_UNAVAILABLE,
                message,
                5,
            ))
        }
    }
}

/// Settles a pushed batch's budget charge at the bytes it stored.
async fn settle_pushed(state: &TelemetryState, charge: Option<&BudgetCharge>, stored_bytes: u64) {
    if let (Some(gate), Some(charge)) = (budget_gate(state), charge) {
        gate.settle_charge(charge, stored_bytes).await;
    }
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
    // `body["run_results"] ?? body["runResults"]`, read only when it holds results.
    let run_results = match obj.get("run_results") {
        None | Some(Value::Null) => obj.get("runResults"),
        given => given,
    }
    .and_then(Value::as_object)
    .filter(|results| results.get("results").is_some_and(Value::is_array));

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
        let outcome = feed_store
            .record_dbt_artifacts(
                &policy.project_id,
                project_name.as_deref(),
                manifest,
                run_results,
            )
            .await
            .map_err(|err| match err {
                // `BadDataException`: the caller's mistake, said as it is.
                crate::secondary_stores::FeedStoreError::BadData(message) => {
                    json_refusal(StatusCode::BAD_REQUEST, message)
                }
                err => {
                    tracing::warn!(
                        project_id = %policy.project_id,
                        error = %err,
                        "dbt artifacts persistence failed"
                    );
                    json_refusal(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        UNEXPLAINED_SERVER_ERROR_MESSAGE,
                    )
                }
            })?;
        write_dbt_test_metric_rows(&state, &policy.project_id, &outcome.metric_rows).await?;
        outcome.summary
    } else {
        // No catalog to match against: what the manifest holds, none of it on a watched table.
        let project = manifest
            .and_then(|m| m.get("metadata"))
            .and_then(|md| md.get("project_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| project_name.clone().filter(|s| !s.is_empty()));
        let Some(project) = project else {
            return Err(json_refusal(
                StatusCode::BAD_REQUEST,
                "Name the dbt project: send its manifest, or the project's name.",
            ));
        };
        let read = manifest.map(read_dbt_manifest).unwrap_or_default();
        let summary = json!({
            "projectName": project,
            "tables": read.tables.len(),
            "matchedTables": 0,
            "tests": read.tests.len(),
            "matchedTests": 0,
            "testResults": 0,
            "run": Value::Null,
        });
        state.record_side_effect("dbt", &policy.project_id, summary.clone());
        summary
    };

    Ok((StatusCode::OK, Json(summary)).into_response())
}

/// `DataCheckIngest.writeCheckMetricRows`: the values an upload's dbt tests
/// found, written to the `Metric` table 5,000 rows to an insert, then the
/// check metric listed in the project's metric catalog (logged, never failed).
async fn write_dbt_test_metric_rows(
    state: &TelemetryState,
    project_id: &str,
    rows: &[Value],
) -> Result<(), Response> {
    if rows.is_empty() {
        return Ok(());
    }
    for chunk in rows.chunks(5_000) {
        write_rows_http(state.ingest_buffer.as_ref(), "MetricItemV3", chunk).await?;
    }
    if let Some(service) = state.otlp_service.as_ref() {
        service
            .service_resolver
            .index_metrics(
                project_id,
                &[MetricTypeEntry {
                    name: DATA_CHECK_METRIC_NAME.to_string(),
                    description: Some(DATA_CHECK_METRIC_DESCRIPTION.to_string()),
                    unit: Some(String::new()),
                    ..Default::default()
                }],
            )
            .await;
    }
    Ok(())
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

    let now = Utc::now();
    let cluster_id =
        resolve_kubernetes_cluster_id(state.pg_pool.as_ref(), &policy.project_id, cluster_name)
            .await;
    let (cost_rows, metrics_req) = build_kubernetes_cost_rows_and_metrics(
        &policy.project_id,
        &cluster_id,
        cluster_name,
        obj,
        allocations,
        now,
        DEFAULT_SECONDARY_RETENTION_DAYS,
    );

    write_rows_http(
        state.ingest_buffer.as_ref(),
        "KubernetesCostAllocationV1",
        &cost_rows,
    )
    .await?;
    if !metrics_req.resource_metrics.is_empty() {
        ingest_otlp_metrics_raw(
            state.ingest_buffer.as_ref(),
            None, // Reserved `oneuptime.kubernetes.cost.*` series are generated internally
            &policy.project_id,
            &policy.id,
            None,
            &metrics_req,
            true,
            0,
        )
        .await
        .map_err(map_wire_codec_error)?;
    }

    Ok((StatusCode::OK, Json(json!({}))).into_response())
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

    // HostCollectorAgent.handleMessage: bytes that are not an AgentToServer are answered 400,
    // with an OpAMP error the supervisor can read.
    let message = match host_collector::opamp::decode_agent_to_server(&decoded) {
        Ok(message) => message,
        Err(_) => {
            let refusal = host_collector::opamp::opamp_error_response(
                &[],
                host_collector::opamp::NOT_AN_AGENT_TO_SERVER_MESSAGE,
            );
            return Ok(opamp_response(StatusCode::BAD_REQUEST, &refusal));
        }
    };

    let response = if let Some(ref feed_store) = state.feed_store {
        feed_store
            .exchange_opamp(&policy.project_id, &message)
            .await
            .map_err(|err| {
                tracing::warn!(
                    project_id = %policy.project_id,
                    error = %err,
                    "opamp exchange failed"
                );
                json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    UNEXPLAINED_SERVER_ERROR_MESSAGE,
                )
            })?
    } else {
        state.record_side_effect(
            "opamp",
            &policy.project_id,
            json!({
                "instanceUid": hex::encode(&message.instance_uid),
                "sequenceNum": message.sequence_num,
            }),
        );
        stateless_opamp_response(&message)
    };
    Ok(opamp_response(StatusCode::OK, &response))
}

/// A `ServerToAgent`, as protobuf.
fn opamp_response(status: StatusCode, message: &host_collector::opamp::ServerToAgent) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/x-protobuf")],
        Bytes::from(host_collector::opamp::encode_server_to_agent(message)),
    )
        .into_response()
}

/// The answer without a database to keep hosts in (the ingest run on its own, in tests and
/// local rigs): the exchange of a host OneUptime knows nothing about, with OneUptime's default
/// for the system the supervisor reports.
fn stateless_opamp_response(
    message: &host_collector::opamp::AgentToServer,
) -> host_collector::opamp::ServerToAgent {
    use host_collector::opamp::{
        describe_agent, exchange_with_host_collector, opamp_error_response,
        opamp_instance_uid_text, report_full_state_response, DesiredConfig,
        HostCollectorAgentState, INSTANCE_UID_MESSAGE, NO_HOST_NAME_MESSAGE,
    };
    if opamp_instance_uid_text(&message.instance_uid).is_none() {
        return opamp_error_response(&message.instance_uid, INSTANCE_UID_MESSAGE);
    }
    // Without hosts kept, a message that does not say which host it is on cannot be placed.
    let Some(description) = describe_agent(message) else {
        return report_full_state_response(&message.instance_uid);
    };
    if description.host_name.is_none() {
        return opamp_error_response(&message.instance_uid, NO_HOST_NAME_MESSAGE);
    }
    let yaml = host_collector::defaults::default_host_collector_config(
        Some(
            description
                .os_type
                .unwrap_or(host_collector::HostCollectorOsType::Any),
        ),
        description
            .host_features
            .unwrap_or(host_collector::defaults::UNKNOWN_HOST_FEATURES),
    );
    exchange_with_host_collector(
        &HostCollectorAgentState::default(),
        message,
        &DesiredConfig::of_yaml(yaml),
    )
    .response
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
        let mp = parse_multipart_form(ct, &decoded, state.upload_max_files_per_request)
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

/// Node's answer to rows for a table this server does not write
/// (`handleParsedWriterInsert`): 503, for a worker that runs a newer image
/// than this writer asks again.
fn known_writer_table(table: &str) -> Result<(), Response> {
    if ou_db_ch::schema::is_analytics_table(table) {
        return Ok(());
    }
    let shown: String = table.chars().take(100).collect();
    Err(json_error(
        StatusCode::SERVICE_UNAVAILABLE,
        format!("Unknown analytics table: {shown}. If this writer pod is mid-rolling-upgrade, retries will succeed once it runs the newer image."),
    ))
}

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
        known_writer_table(table)?;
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
    known_writer_table(table)?;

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

#[cfg(test)]
mod tests {
    use super::*;

    fn otlp_attribute(record: &OtlpLogRecord, key: &str) -> Option<String> {
        record
            .attributes
            .iter()
            .find(|kv| kv.key == key)
            .and_then(|kv| match &kv.value {
                AnyValue::String(text) => Some(text.clone()),
                _ => None,
            })
    }

    fn row_attribute(row: &Value, key: &str) -> Option<String> {
        row["attributes"]
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
    }

    /// The keys Node's `SyslogAttribute` names, and those this server wrote in their place.
    const NODE_SYSLOG_KEYS: [&str; 13] = [
        "syslog.raw",
        "syslog.hostname",
        "syslog.appName",
        "syslog.processId",
        "syslog.messageId",
        "syslog.version",
        "syslog.priority",
        "syslog.severity.code",
        "syslog.severity.name",
        "syslog.facility.code",
        "syslog.facility.name",
        "syslog.structured.raw",
        "syslog.structured.exampleSDID_32473.iut",
    ];
    const KEYS_NODE_NEVER_WROTE: [&str; 7] = [
        "syslog.app_name",
        "syslog.proc_id",
        "syslog.msg_id",
        "syslog.facility",
        "syslog.severity",
        "syslog.sd.exampleSDID@32473.iut",
        "syslog.sd.exampleSDID_32473.iut",
    ];
    const RFC5424_LINE: &str = r#"<165>1 2026-12-11T22:14:15.003Z mymachine.example.com evntslog 1234 ID47 [exampleSDID@32473 iut="3" eventSource="Application"][examplePriority@32473 class="high"] An application event"#;

    #[test]
    fn a_syslog_line_is_stored_under_node_keys_on_both_syslog_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let msg = parse_syslog_message(RFC5424_LINE).ok_or("the line is read")?;
        assert_eq!(
            msg.structured_data_raw.as_deref(),
            Some(
                r#"[exampleSDID@32473 iut="3" eventSource="Application"][examplePriority@32473 class="high"]"#
            )
        );
        let row = syslog_to_log_row("project-1", &msg);
        let (service, _, record) =
            syslog_to_otlp_record(&msg, &SyslogReading::without_device(&msg), None, 1);
        let expected = [
            ("syslog.raw", RFC5424_LINE),
            ("syslog.hostname", "mymachine.example.com"),
            ("syslog.appName", "evntslog"),
            ("syslog.processId", "1234"),
            ("syslog.messageId", "ID47"),
            ("syslog.version", "1"),
            ("syslog.priority", "165"),
            ("syslog.severity.code", "5"),
            ("syslog.severity.name", "notice"),
            ("syslog.facility.code", "20"),
            ("syslog.facility.name", "local4"),
            (
                "syslog.structured.raw",
                r#"[exampleSDID@32473 iut="3" eventSource="Application"][examplePriority@32473 class="high"]"#,
            ),
            ("syslog.structured.exampleSDID_32473.iut", "3"),
            (
                "syslog.structured.exampleSDID_32473.eventSource",
                "Application",
            ),
            ("syslog.structured.examplePriority_32473.class", "high"),
        ];
        for (key, value) in expected {
            assert_eq!(
                row_attribute(&row, key).as_deref(),
                Some(value),
                "row {key}"
            );
            assert_eq!(
                otlp_attribute(&record, key).as_deref(),
                Some(value),
                "OTLP {key}"
            );
        }
        for key in NODE_SYSLOG_KEYS {
            assert!(row_attribute(&row, key).is_some(), "row {key}");
        }
        for key in KEYS_NODE_NEVER_WROTE {
            assert_eq!(row_attribute(&row, key), None, "row {key}");
            assert_eq!(otlp_attribute(&record, key), None, "OTLP {key}");
        }
        // Notice is stored as Node stores it: Information, 10.
        assert_eq!(record.severity_number, 10);
        assert_eq!(record.severity_text, "Information");
        assert_eq!(row["severityNumber"], 10);
        assert_eq!(row["severityText"], "Information");
        // With no service header, the program names the service.
        assert_eq!(service, "evntslog");
        Ok(())
    }

    #[test]
    fn a_posted_syslog_line_takes_its_service_as_node_named_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let named = parse_syslog_message(RFC5424_LINE).ok_or("the line is read")?;
        let reading = SyslogReading::without_device(&named);
        let (service, _, _) = syslog_to_otlp_record(&named, &reading, Some("billing"), 1);
        assert_eq!(service, "billing");
        let host_only =
            parse_syslog_message("<13>1 2026-12-11T22:14:15Z edge-router - - - link up")
                .ok_or("the line is read")?;
        let reading = SyslogReading::without_device(&host_only);
        assert_eq!(
            syslog_to_otlp_record(&host_only, &reading, None, 1).0,
            "edge-router"
        );
        let bare = parse_syslog_message("just words").ok_or("the line is read")?;
        let reading = SyslogReading::without_device(&bare);
        let (service, _, record) = syslog_to_otlp_record(&bare, &reading, None, 1);
        assert_eq!(service, "Syslog");
        // A line with no priority says no severity: Unspecified, as Node stored it.
        assert_eq!(
            (record.severity_number, record.severity_text.as_str()),
            (0, "Unspecified")
        );
        Ok(())
    }

    #[test]
    fn each_syslog_severity_and_facility_has_node_name_and_log_severity() {
        let stored: Vec<(&str, &str, i32)> = (0..=7).map(map_syslog_severity).collect();
        assert_eq!(
            stored,
            vec![
                ("emergency", "Fatal", 21),
                ("alert", "Error", 19),
                ("critical", "Error", 18),
                ("error", "Error", 17),
                ("warning", "Warning", 13),
                ("notice", "Information", 10),
                ("informational", "Information", 9),
                ("debug", "Debug", 5),
            ]
        );
        // Each is the level word its keyword is (`SYSLOG_TO_OTEL_SEVERITY`).
        for (code, keyword) in [
            "EMERG", "ALERT", "CRIT", "ERR", "WARNING", "NOTICE", "INFO", "DEBUG",
        ]
        .iter()
        .enumerate()
        {
            let (_, text, number) = map_syslog_severity(u8::try_from(code).unwrap_or(7));
            assert_eq!(log_severity_number_from_text(keyword), number, "{keyword}");
            assert_eq!(
                canonical_severity_text_for_number(number),
                text,
                "{keyword}"
            );
        }
        assert_eq!(syslog_facility_label(4), "security");
        assert_eq!(syslog_facility_label(13), "log_audit");
        assert_eq!(syslog_facility_label(23), "local7");
        assert_eq!(syslog_facility_label(24), "unknown");
        assert_eq!(syslog_severity_label(8), "unknown");
        assert_eq!(
            syslog_structured_data_attribute_key("origin@32473", "software version"),
            "syslog.structured.origin_32473.software_version"
        );
        assert_eq!(
            syslog_structured_data_attribute_key("x", "\u{1F600}"),
            "syslog.structured.x.__"
        );
    }

    #[test]
    fn a_cisco_line_is_the_interface_down_it_says_on_both_syslog_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let msg = parse_syslog_message(
            "<187>Dec 11 22:00:01 core-sw-1 %LINK-3-UPDOWN: Interface GigabitEthernet0/1, changed state to down",
        ).ok_or("the line is read")?;
        let row = syslog_to_log_row("project-1", &msg);
        let (_, _, record) =
            syslog_to_otlp_record(&msg, &SyslogReading::without_device(&msg), None, 1);
        for (key, value) in [
            ("event.domain", "network"),
            ("event.name", "interface.down"),
            ("event.kind", "problem"),
            ("event.category", "interface"),
            ("network.interface.name", "GigabitEthernet0/1"),
            ("event.device", "core-sw-1"),
            ("syslog.parser", "cisco"),
            ("syslog.vendor", "Cisco"),
            ("cisco.mnemonic", "UPDOWN"),
        ] {
            assert_eq!(
                row_attribute(&row, key).as_deref(),
                Some(value),
                "row {key}"
            );
            assert_eq!(
                otlp_attribute(&record, key).as_deref(),
                Some(value),
                "otlp {key}"
            );
        }
        // What ingest read of the header stays its own.
        assert_eq!(
            row_attribute(&row, "syslog.hostname").as_deref(),
            Some("core-sw-1")
        );
        assert_eq!(
            otlp_attribute(&record, "host.name").as_deref(),
            Some("core-sw-1")
        );
        Ok(())
    }

    #[test]
    fn an_sshd_line_names_who_failed_to_sign_in_and_from_where(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let msg = parse_syslog_message(
            "<38>1 2026-12-11T22:00:00Z gw-1 sshd 4321 - - Failed password for invalid user admin from 192.0.2.10 port 51234 ssh2",
        ).ok_or("the line is read")?;
        let row = syslog_to_log_row("project-1", &msg);
        for (key, value) in [
            ("event.name", "auth.login_failed"),
            ("user.name", "admin"),
            ("client.address", "192.0.2.10"),
            ("network.protocol.name", "ssh"),
            ("event.device", "gw-1"),
            ("syslog.parser", "linux"),
        ] {
            assert_eq!(row_attribute(&row, key).as_deref(), Some(value), "{key}");
        }
        assert_eq!(row_attribute(&row, "syslog.vendor"), None);
        Ok(())
    }

    #[test]
    fn a_cef_severity_counts_only_for_a_line_without_a_priority(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let bare = parse_syslog_message("CEF:0|Acme|FW|1.0|100|Blocked|8|src=1.2.3.4")
            .ok_or("the line is read")?;
        let (_, _, record) =
            syslog_to_otlp_record(&bare, &SyslogReading::without_device(&bare), None, 1);
        // CEF 8 is an error (syslog 3).
        assert_eq!(record.severity_number, 17);
        assert_eq!(
            otlp_attribute(&record, "cef.vendor").as_deref(),
            Some("Acme")
        );
        assert_eq!(
            otlp_attribute(&record, "cef.src").as_deref(),
            Some("1.2.3.4")
        );
        assert_eq!(
            otlp_attribute(&record, "syslog.parser").as_deref(),
            Some("cef")
        );
        assert_eq!(otlp_attribute(&record, "event.domain"), None);
        let row = syslog_to_log_row("project-1", &bare);
        assert_eq!(
            row_attribute(&row, "syslog.severity.code").as_deref(),
            Some("3")
        );

        // The priority says informational: the line's own CEF severity does not change it.
        let with_priority = parse_syslog_message("<134>1 2026-12-11T22:00:00Z fw1 auth - - - CEF:0|Acme|FW|1.0|100|Blocked|8|src=1.2.3.4").ok_or("the line is read")?;
        let (_, _, record) = syslog_to_otlp_record(
            &with_priority,
            &SyslogReading::without_device(&with_priority),
            None,
            1,
        );
        assert_eq!(record.severity_number, 9);
        Ok(())
    }

    #[test]
    fn a_line_no_parser_knows_is_stored_as_it_came() -> Result<(), Box<dyn std::error::Error>> {
        let msg = parse_syslog_message("<14>Dec 11 22:00:01 app-1 billing: invoice 42 sent")
            .ok_or("the line is read")?;
        let row = syslog_to_log_row("project-1", &msg);
        let keys: Vec<&String> = row["attributes"]
            .as_object()
            .map(|attributes| attributes.keys().collect())
            .unwrap_or_default();
        assert!(
            keys.iter()
                .all(|key| !key.starts_with("event.") && *key != "syslog.parser"),
            "{keys:?}"
        );
        Ok(())
    }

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
