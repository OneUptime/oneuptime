//! Phase 3.3 (#13717): Secondary Telemetry Protocols, Syslog UDP/TCP Listener,
//! Pure-Rust MQTT v3.1.1 Broker (TCP + WebSocket), Cloud Streams (AWS Firehose,
//! GCP Pub/Sub, Azure Event Hubs, Vercel Log Drain), Pyroscope, Specialized
//! Feeds, and Internal Telemetry-Writer Endpoints.

mod cloud_streams;
mod fluent_syslog;
mod fluentd;
mod mqtt;
mod pyroscope_feeds;
mod security_events;
#[cfg(test)]
mod tests;
mod vercel;

pub use cloud_streams::*;
pub use fluent_syslog::*;
use fluentd::*;
pub use mqtt::*;
use pyroscope_feeds::*;
pub use security_events::ThreatStamps;
use security_events::*;
use vercel::{vercel_logs, vercel_records};

pub(super) use crate::auth::{
    authenticate_http, bearer_as_sent, check_project_signal_shed_429, check_telemetry_token,
    ingestion_disabled_ok_response, read_oneuptime_token, read_token_or, refused_key,
    stamp_key_use, thrown_refusal, CloudStreamLookup, CloudStreamRefusalReason,
    CloudStreamSighting, IngestSignal, IngestionKeyError, KeyType, OidcVerifyError,
    TelemetryIngestSurface, TelemetryKeyStore, TelemetryState,
};
pub(super) use crate::aws_firehose_metrics::{
    decode_delimited_otlp_metrics, decode_json_metric_record, read_concatenated_json,
    read_metric_resource_facts, shape_streamed_metrics, stamp_connection,
};
pub(super) use crate::compatible::{compatible_key, decode_base64_like_node, KeyScheme};
pub(super) use crate::dbt::{
    read_dbt_manifest, read_dbt_node_order, DbtNodeOrder, DATA_CHECK_METRIC_DESCRIPTION,
    DATA_CHECK_METRIC_NAME,
};
pub(super) use crate::dsym::{self, DsymStoreBackend, DsymUpload, UploadedDsymPart};
pub(super) use crate::host_collector;
pub(super) use crate::otlp_bridge::{
    budget_gate, count_batch, datetime_to_unix_nano, ingest_otlp_logs, ingest_otlp_logs_raw,
    ingest_otlp_metrics_raw, ingest_otlp_profiles, ingest_reserved_metrics_kept_from_their_time,
    kv_str, materialize_otlp_logs_to_json, materialize_otlp_metrics_to_json, service_name_header,
    OverBudget,
};
pub(super) use crate::secondary_decoders::{
    build_kubernetes_cost_rows_and_metrics, cloudwatch_log_event_to_otlp, decode_pyroscope_profile,
    decompress_pyroscope_if_needed, kubernetes_cost_retention, mqtt_payload_to_otlp_metrics,
    resolve_kubernetes_cluster_id, unpack_pyroscope_upload, wrap_scope_logs, PyroscopeDecodeError,
    PyroscopeDecodeInput, MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES,
    MAX_DECOMPRESSED_PYROSCOPE_REQUEST_BYTES, PYROSCOPE_TOO_LARGE_MESSAGE,
};
pub(super) use crate::secondary_stores::{
    DedupClaimOutcome, DedupNamespace, DATA_PIPELINE_METRICS,
};
pub(super) use crate::telemetry_writer::{
    telemetry_wal_handoff, telemetry_writer_insert, telemetry_writer_shed_rate,
};
pub(super) use crate::wire::{
    capture_request_id, decode_http_body, extract_bearer_token, gunzip_bounded, header_str,
    hold_share, is_gzip_magic, json_error, json_refusal, json_refusal_with_retry_after,
    log_requests_too_large, map_wire_codec_error, parse_multipart_form, read_body_http,
    read_body_within, unexplained_refusal_response, unpack_in_room, verify_hmac_sha1_hex,
    verify_hmac_sha256_hex, wait_for_room, write_ch_rows, write_own_rows_http, write_rows_http,
    BodyReadRefusal, ProtoReader, WireCodecError, UNEXPLAINED_SERVER_ERROR_MESSAGE,
};
pub(super) use axum::body::{Body, Bytes};
pub(super) use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
pub(super) use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
pub(super) use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
pub(super) use axum::middleware::Next;
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::routing::{get, post};
pub(super) use axum::{Json, Router};
pub(super) use base64::engine::general_purpose::STANDARD as BASE64_STD;
pub(super) use base64::Engine as _;
pub(super) use chrono::{DateTime, Utc};
pub(super) use ou_config::{js_json, EnvSource};
pub(super) use ou_db_ch::change_events::{
    build_change_event_db_row, extract_change_event_entries, parse_change_event_entry,
    resolve_change_event_service_name, ChangeEventEntityRef,
    DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS, MAX_CHANGE_EVENTS_PER_REQUEST,
};
pub(super) use ou_db_ch::IngestBuffer;
pub(super) use ou_monitor::probe_flow_syslog::{
    map_syslog_severity, syslog_facility_label, syslog_message_to_log_item_v3_row,
    syslog_severity_label, DEFAULT_SYSLOG_RETENTION_DAYS,
};
pub(super) use ou_monitor::syslog_device_matcher::{
    find_syslog_device_in_project, SyslogDeviceAttribution,
};
pub(super) use ou_network_events::syslog::message::{
    parse_syslog_message, syslog_structured_data_attribute_key, ParsedSyslogMessage,
};
pub(super) use ou_network_events::syslog::normalizer::{
    normalize as normalize_syslog, NormalizedSyslogMessage,
};
pub(super) use ou_network_events::syslog::vendor::{SyslogParseInput, SyslogParserId};
pub(super) use ou_network_events::{mark_network_event, network_event_name, NetworkEventAttribute};
pub(super) use ou_runtime::app_metrics::telemetry_ingest::{self, IngestRoute};
pub(super) use ou_runtime::ingest_metrics::{
    ingest_metrics_middleware, route_ending, IngestRoutes,
};
pub(super) use ou_security::request_body_too_large_response;
pub(super) use ou_telemetry::auth::{
    BudgetCharge, BudgetSignal, RpmDecision, TelemetryIngestionSwitch,
};
pub(super) use ou_telemetry::aws_stream_stack::read_aws_stream_stack;
pub(super) use ou_telemetry::cloud_stream_readings::{
    note_delivery as note_stream_readings_delivery, StreamedReadingSource,
};
pub(super) use ou_telemetry::ingest_refusals::{count_key_refusal, TelemetryIngestRefusalReason};
pub(super) use ou_telemetry::ingestion_keys::{is_uuid, secret_digest, secret_digests_match};
pub(super) use ou_telemetry::key_refusals::RefusedKey;
pub(super) use ou_telemetry::metric_catalog::MetricTypeEntry;
pub(super) use ou_telemetry::otlp_codec::{
    canonical_severity_text_for_number, log_severity_number_from_text, AnyValue,
    InstrumentationScope, KeyValue, NumberDataPoint, NumberValue, OtlpLogRecord, OtlpLogsRequest,
    OtlpMetric, OtlpMetricData, OtlpMetricsRequest, OtlpResource, ResourceLogs, ResourceMetrics,
    ScopeLogs, ScopeMetrics,
};
pub(super) use ou_telemetry::otlp_http::OtlpIngestService;
pub(super) use ou_telemetry::otlp_http::ProjectPipelineConfig;
pub(super) use ou_telemetry::service_resolution::{
    resolve_telemetry_retention_days, ServiceResolutionError, TelemetryPillar, SERVICE_ENTITY_TYPE,
};
pub(super) use serde::Deserialize;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::PgPool;
pub(super) use std::collections::{BTreeMap, HashMap, HashSet};
pub(super) use std::net::SocketAddr;
pub(super) use std::sync::atomic::{AtomicUsize, Ordering};
pub(super) use std::sync::Arc;
pub(super) use std::time::{Duration, Instant};
pub(super) use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};
pub(super) use tokio::net::{TcpListener, UdpSocket};
pub(super) use uuid::Uuid;
use TelemetryIngestSurface as S;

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
    router_with_mqtt(state, Some(Arc::new(broker)))
}

/// What a secondary route that reads a body takes its caller's key with, by the route's path (with
/// or without `/telemetry`, and a trailing slash): the key its handler reads - from OneUptime's
/// headers, or where its clients send it - and the surface it writes to, as the handler hands
/// them to [`authenticate_http`]; and whether the handler answers before its key while ingestion
/// is switched off. `None` for a route that reads no body, or whose caller is told apart another
/// way (Firehose's and Pub/Sub's stream keys, a Fivetran delivery's signature over its body, the
/// writer's cluster key).
pub(super) fn secondary_body_route(
    path: &str,
    headers: &HeaderMap,
) -> Option<(Option<String>, TelemetryIngestSurface, bool)> {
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
pub(super) async fn key_before_body(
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
pub(super) fn secondary_ingest_route(method: &Method, path: &str) -> Option<IngestRoute> {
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

pub(super) async fn authorize_cluster_key_middleware(
    State(key_store): State<Arc<dyn TelemetryKeyStore>>,
    req: Request,
    next: Next,
) -> Response {
    key_store
        .cluster_key_authorization()
        .authorize_request(req, next)
        .await
}

/// Builds the secondary telemetry router with an explicitly configured `MqttBroker`, or without
/// MQTT for `None`.
pub fn router_with_mqtt(state: TelemetryState, mqtt_broker: Option<Arc<MqttBroker>>) -> Router {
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
        .route("/telemetry-writer/handoff", post(telemetry_wal_handoff))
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

    let ws_mqtt = match mqtt_broker {
        Some(broker) => Router::new()
            .route("/mqtt", get(mqtt_ws_upgrade))
            .with_state(broker),
        None => Router::new(),
    };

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
        .layer(axum::middleware::from_fn(hold_share))
        .layer(axum::middleware::from_fn(log_requests_too_large))
        .layer(axum::middleware::from_fn(capture_request_id))
        .layer(axum::middleware::from_fn_with_state(
            secondary_ingest_route as IngestRoutes,
            ingest_metrics_middleware,
        ))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
}

// ============================================================================
// 7. Internal Metrics Endpoints
// ============================================================================

pub(super) async fn metrics_queue_size(State(state): State<TelemetryState>) -> Response {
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

pub(super) fn json_value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

pub(super) fn flatten_string_map(obj: &Map<String, Value>) -> Map<String, Value> {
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
