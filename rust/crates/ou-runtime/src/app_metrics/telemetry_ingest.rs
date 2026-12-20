//! The telemetry OneUptime takes in for its projects, as AppMetrics.ts defines it.
//! `telemetry.signal` is the kind, such as `logs` or `traces`, and `telemetry.surface` how it
//! came: an OTLP route, a compatible endpoint, an upload, gRPC or MQTT.

use super::{
    counter, gauge, histogram, up_down_counter, Metric, FANIN_BATCH_ROWS_BUCKETS,
    INGEST_DURATION_BUCKETS_IN_MS, INGEST_PAYLOAD_SIZE_BUCKETS_IN_BYTES,
};

const SIGNAL_SURFACE: &[&str] = &["telemetry.signal", "telemetry.surface"];
const SIGNAL: &[&str] = &["telemetry.signal"];
const TABLE: &[&str] = &["db.collection.name"];
const TABLE_OUTCOME: &[&str] = &["db.collection.name", "outcome"];

pub static REQUEST_COUNT: Metric = counter(
    "telemetry.ingest.request.count",
    "1",
    &[
        "telemetry.signal",
        "telemetry.surface",
        "outcome",
        "drop.reason",
    ],
    "Number of telemetry ingestion requests received, partitioned by signal, surface and outcome.",
);
pub static REQUEST_DURATION: Metric = histogram(
    "telemetry.ingest.request.duration",
    "ms",
    &["telemetry.signal", "telemetry.surface", "outcome"],
    INGEST_DURATION_BUCKETS_IN_MS,
    "Duration of telemetry ingestion request handling.",
);
pub static REQUEST_PAYLOAD_SIZE: Metric = histogram(
    "telemetry.ingest.request.payload.size",
    "By",
    SIGNAL_SURFACE,
    INGEST_PAYLOAD_SIZE_BUCKETS_IN_BYTES,
    "Size of telemetry ingestion request payloads as received, before decompression.",
);
pub static BYTES: Metric = counter(
    "telemetry.ingest.bytes",
    "By",
    SIGNAL_SURFACE,
    "Total bytes of telemetry payloads received at ingestion endpoints, before decompression, partitioned by signal and surface.",
);
pub static DECODED_BYTES: Metric = counter(
    "telemetry.ingest.decoded.bytes",
    "By",
    SIGNAL,
    "Total decompressed/decoded telemetry payload bytes processed by ingestion workers, partitioned by signal.",
);
pub static DECODED_SIZE: Metric = histogram(
    "telemetry.ingest.decoded.size",
    "By",
    SIGNAL,
    INGEST_PAYLOAD_SIZE_BUCKETS_IN_BYTES,
    "Distribution of decompressed/decoded telemetry payload sizes processed by ingestion workers, partitioned by signal.",
);
pub static RECORDS: Metric = counter(
    "telemetry.ingest.records",
    "1",
    SIGNAL,
    "Total number of telemetry records (logs, spans, metrics, profiles, exceptions, events, replay chunks) processed during ingestion, partitioned by signal.",
);
pub static PERSISTED_ROWS: Metric = counter(
    "telemetry.ingest.persisted.rows",
    "1",
    TABLE,
    "Total rows persisted to ClickHouse during telemetry ingestion, partitioned by table.",
);
pub static PERSISTED_BYTES: Metric = counter(
    "telemetry.ingest.persisted.bytes",
    "By",
    TABLE,
    "Total encoded bytes persisted to ClickHouse during telemetry ingestion, partitioned by table.",
);
pub static REJECTED_COUNT: Metric = counter(
    "telemetry.ingest.rejected.count",
    "1",
    &["telemetry.signal", "telemetry.surface", "reason"],
    "Number of telemetry ingestion requests or batches rejected, shed, or dropped before persistence, partitioned by signal, surface and reason.",
);
pub static DROPPED_COUNT: Metric = counter(
    "oneuptime.telemetry.ingest.dropped.count",
    "1",
    &[
        "telemetry.signal",
        "oneuptime.drop_filter.action",
        "oneuptime.project.id",
        "oneuptime.drop_filter.id",
    ],
    "Number of telemetry records discarded by a project's drop filters, partitioned by signal, action, project and filter.",
);
pub static MQTT_ACTIVE_CONNECTIONS: Metric = up_down_counter(
    "oneuptime.telemetry.mqtt.active_connections",
    "1",
    &[],
    "Number of active MQTT telemetry client connections on this pod.",
);
pub static FANIN_FLUSH_COUNT: Metric = counter(
    "oneuptime.telemetry.fanin.flush.count",
    "1",
    TABLE_OUTCOME,
    "Number of ClickHouse batch flushes executed by TelemetryFanInWriter, partitioned by table and outcome.",
);
pub static FANIN_FLUSH_DURATION: Metric = histogram(
    "oneuptime.telemetry.fanin.flush.duration",
    "ms",
    TABLE_OUTCOME,
    INGEST_DURATION_BUCKETS_IN_MS,
    "Duration of TelemetryFanInWriter batch flushes to ClickHouse or telemetry-writer, partitioned by table and outcome.",
);
pub static FANIN_BATCH_ROWS: Metric = histogram(
    "oneuptime.telemetry.fanin.batch.rows",
    "1",
    TABLE,
    FANIN_BATCH_ROWS_BUCKETS,
    "Number of rows per TelemetryFanInWriter batch flush, partitioned by table.",
);
pub static FANIN_BATCH_BYTES: Metric = histogram(
    "oneuptime.telemetry.fanin.batch.bytes",
    "By",
    TABLE,
    INGEST_PAYLOAD_SIZE_BUCKETS_IN_BYTES,
    "Estimated JSON byte size per TelemetryFanInWriter batch flush, partitioned by table.",
);
pub static FANIN_RETRY_COUNT: Metric = counter(
    "oneuptime.telemetry.fanin.retry.count",
    "1",
    &["db.collection.name", "oneuptime.fanin.held"],
    "Number of transient insert retries in TelemetryFanInWriter, partitioned by table.",
);
pub static FANIN_TOO_MANY_PARTITIONS_ROWS: Metric = counter(
    "oneuptime.telemetry.fanin.too_many_partitions.rows",
    "1",
    TABLE,
    "Rows of inserts ClickHouse refused for falling in too many partitions, inserted again synchronously by TelemetryFanInWriter, partitioned by table.",
);
pub static FANIN_BUFFERED_ROWS: Metric = gauge(
    "oneuptime.telemetry.fanin.buffered_rows",
    "1",
    TABLE,
    "Rows currently buffered in TelemetryFanInWriter waiting for batch flush, partitioned by table.",
);
pub static FANIN_PENDING_BYTES: Metric = gauge(
    "oneuptime.telemetry.fanin.pending_bytes",
    "By",
    &[],
    "Total estimated bytes currently buffered or in flight in TelemetryFanInWriter.",
);
pub static FANIN_ACTIVE_INSERTS: Metric = gauge(
    "oneuptime.telemetry.fanin.active_inserts",
    "1",
    &[],
    "Number of ClickHouse batch inserts currently in flight in TelemetryFanInWriter.",
);
pub static FANIN_CAPACITY_WAITERS: Metric = gauge(
    "oneuptime.telemetry.fanin.capacity_waiters",
    "1",
    &[],
    "Number of TelemetryFanInWriter submissions currently blocked waiting for buffer capacity.",
);
pub static WRITER_REQUEST_COUNT: Metric = counter(
    "oneuptime.telemetry.writer.request.count",
    "1",
    TABLE_OUTCOME,
    "Number of internal telemetry-writer insert requests handled, partitioned by table and outcome.",
);
pub static WRITER_REQUEST_DURATION: Metric = histogram(
    "oneuptime.telemetry.writer.request.duration",
    "ms",
    TABLE_OUTCOME,
    INGEST_DURATION_BUCKETS_IN_MS,
    "Duration of internal telemetry-writer insert request handling, partitioned by table and outcome.",
);
pub static WRITER_SHED_COUNT: Metric = counter(
    "oneuptime.telemetry.writer.shed.count",
    "1",
    &[],
    "Number of insert requests shed with 429 by the telemetry-writer admission gate.",
);
pub static WRITER_FORWARD_BYTES: Metric = counter(
    "oneuptime.telemetry.writer.forward.bytes",
    "By",
    &["db.collection.name", "encoding"],
    "Total bytes forwarded from worker pods to the telemetry-writer tier, partitioned by table and encoding (raw or gzip).",
);
pub static WRITER_FORWARD_SPLITS_COUNT: Metric = counter(
    "oneuptime.telemetry.writer.forward.splits.count",
    "1",
    TABLE,
    "Number of oversized telemetry-writer batches split in half before forwarding, partitioned by table.",
);
pub static WRITER_INFLIGHT: Metric = gauge(
    "oneuptime.telemetry.writer.inflight",
    "1",
    &[],
    "Number of insert requests currently in flight on this telemetry-writer pod.",
);
pub static WRITER_INFLIGHT_BYTES: Metric = gauge(
    "oneuptime.telemetry.writer.inflight_bytes",
    "By",
    &[],
    "Estimated bytes currently in flight on this telemetry-writer pod.",
);
pub static BODY_STORE_OPERATION_COUNT: Metric = counter(
    "oneuptime.telemetry.body_store.operation.count",
    "1",
    &["operation", "outcome"],
    "Number of TelemetryBodyStore operations (store, read, delete), partitioned by operation and outcome.",
);
pub static BODY_STORE_OPERATION_DURATION: Metric = histogram(
    "oneuptime.telemetry.body_store.operation.duration",
    "ms",
    &["operation"],
    INGEST_DURATION_BUCKETS_IN_MS,
    "Duration of TelemetryBodyStore operations (store, read, delete).",
);
pub static BODY_STORE_BYTES: Metric = counter(
    "oneuptime.telemetry.body_store.bytes",
    "By",
    &["operation"],
    "Total payload bytes stored in or read from TelemetryBodyStore, partitioned by operation (store, read). compress_in and compress_out are an uncompressed body's bytes before and after the queue zstd-codes it for the store.",
);
pub static DECODE_BUDGET_WAIT_DURATION: Metric = histogram(
    "oneuptime.telemetry.decode_budget.wait.duration",
    "ms",
    &[],
    INGEST_DURATION_BUCKETS_IN_MS,
    "Time worker jobs waited for memory admission in TelemetryDecodeByteBudget.",
);
pub static DECODE_BUDGET_INFLIGHT_BYTES: Metric = gauge(
    "oneuptime.telemetry.decode_budget.inflight_bytes",
    "By",
    &[],
    "Bytes currently leased by active telemetry payload decodes on this worker.",
);
pub static DECODE_BUDGET_WAITING: Metric = gauge(
    "oneuptime.telemetry.decode_budget.waiting",
    "1",
    &[],
    "Number of telemetry decode jobs currently waiting for decode byte budget.",
);
pub static ADDRESS_VAULT_WRITE_COUNT: Metric = counter(
    "oneuptime.security.address_vault.write.count",
    "1",
    &[
        "oneuptime.telemetry.signal",
        "oneuptime.security.address_vault.outcome",
    ],
    "Addresses an IP Address Hash scrub rule hid that ingest wrote to Security Events' address vault, partitioned by signal and outcome (written, failed, skipped).",
);
pub static USER_VAULT_WRITE_COUNT: Metric = counter(
    "oneuptime.security.user_vault.write.count",
    "1",
    &[
        "oneuptime.telemetry.signal",
        "oneuptime.security.user_vault.outcome",
    ],
    "Users a Hash scrub rule hid that ingest wrote to Security Events' user vault, partitioned by signal and outcome (written, failed, skipped, refused).",
);

/// Every metric of the page's telemetry ingestion table, in its order.
pub static ALL: [&Metric; 37] = [
    &REQUEST_COUNT,
    &REQUEST_DURATION,
    &REQUEST_PAYLOAD_SIZE,
    &BYTES,
    &DECODED_BYTES,
    &DECODED_SIZE,
    &RECORDS,
    &PERSISTED_ROWS,
    &PERSISTED_BYTES,
    &REJECTED_COUNT,
    &DROPPED_COUNT,
    &MQTT_ACTIVE_CONNECTIONS,
    &FANIN_FLUSH_COUNT,
    &FANIN_FLUSH_DURATION,
    &FANIN_BATCH_ROWS,
    &FANIN_BATCH_BYTES,
    &FANIN_RETRY_COUNT,
    &FANIN_TOO_MANY_PARTITIONS_ROWS,
    &FANIN_BUFFERED_ROWS,
    &FANIN_PENDING_BYTES,
    &FANIN_ACTIVE_INSERTS,
    &FANIN_CAPACITY_WAITERS,
    &WRITER_REQUEST_COUNT,
    &WRITER_REQUEST_DURATION,
    &WRITER_SHED_COUNT,
    &WRITER_FORWARD_BYTES,
    &WRITER_FORWARD_SPLITS_COUNT,
    &WRITER_INFLIGHT,
    &WRITER_INFLIGHT_BYTES,
    &BODY_STORE_OPERATION_COUNT,
    &BODY_STORE_OPERATION_DURATION,
    &BODY_STORE_BYTES,
    &DECODE_BUDGET_WAIT_DURATION,
    &DECODE_BUDGET_INFLIGHT_BYTES,
    &DECODE_BUDGET_WAITING,
    &ADDRESS_VAULT_WRITE_COUNT,
    &USER_VAULT_WRITE_COUNT,
];

/// Those this release does not record yet: none.
pub static NOT_RECORDED: [&Metric; 0] = [];

/// Those of what a Rust server does not have: Node's queue (it decodes each payload while it
/// answers its request, and keeps none waiting, Node's `TelemetryBodyStore` and
/// `TelemetryDecodeByteBudget`); a write held for room in the buffer (it refuses one when the
/// buffer is full); and Security Events' vaults (it keeps no address or user a scrub rule hid).
pub static NO_COUNTERPART: [&Metric; 9] = [
    &BODY_STORE_OPERATION_COUNT,
    &BODY_STORE_OPERATION_DURATION,
    &BODY_STORE_BYTES,
    &DECODE_BUDGET_WAIT_DURATION,
    &DECODE_BUDGET_INFLIGHT_BYTES,
    &DECODE_BUDGET_WAITING,
    &FANIN_CAPACITY_WAITERS,
    &ADDRESS_VAULT_WRITE_COUNT,
    &USER_VAULT_WRITE_COUNT,
];

/// The signal and surface a route's requests are counted under (Node's
/// `ingestMetricsMiddleware(signal, surface)`): `telemetry.signal`, such as `logs`, and
/// `telemetry.surface`, such as `fluent` or `otel-logs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IngestRoute {
    /// `telemetry.signal`.
    pub signal: &'static str,
    /// `telemetry.surface`.
    pub surface: &'static str,
}

impl IngestRoute {
    /// The route of `signal`, arriving by `surface`.
    pub const fn new(signal: &'static str, surface: &'static str) -> Self {
        Self { signal, surface }
    }
}

/// What an answer says of the request (`outcome`): `accepted` for 2xx, `rejected` for 4xx,
/// and `error` for anything else, a client that left before any answer among them: its
/// sender saw no success, and will send it again.
pub fn outcome_of(status_code: u16) -> &'static str {
    match status_code {
        200..=299 => "accepted",
        400..=499 => "rejected",
        _ => "error",
    }
}

/// Records a payload as it was received, before its coding is undone (`emitPayloadBytes`):
/// its size, and the bytes taken in. An empty one records nothing.
pub fn record_payload(route: IngestRoute, bytes: u64) {
    if bytes == 0 {
        return;
    }
    let attributes = [
        ("telemetry.signal", route.signal),
        ("telemetry.surface", route.surface),
    ];
    REQUEST_PAYLOAD_SIZE.record(bytes as f64, &attributes);
    BYTES.add(bytes as f64, &attributes);
}

/// Records one request a route or a protocol took in
/// (`IngestRequestMetrics.recordProtocolIngest`): counted, and timed, by `outcome`, with
/// its payload as it was received.
pub fn record_request(route: IngestRoute, outcome: &str, duration_ms: f64, payload_bytes: u64) {
    record_payload(route, payload_bytes);
    record_answer(route, outcome, duration_ms, &[]);
}

/// Counts one request or batch refused, shed or dropped before it was stored
/// (`telemetry.ingest.rejected.count`), by its `signal` (`all` for a refusal of its key,
/// which every signal shares), the `surface` it came by and Node's `reason`.
pub fn count_rejected(signal: &str, surface: &str, reason: &str) {
    REJECTED_COUNT.add(
        1.0,
        &[
            ("telemetry.signal", signal),
            ("telemetry.surface", surface),
            ("reason", reason),
        ],
    );
}

/// Counts and times one request by `outcome`, with any `more` attributes it is counted
/// under (session replay's gate reason).
pub fn record_answer(route: IngestRoute, outcome: &str, duration_ms: f64, more: &[(&str, &str)]) {
    let mut attributes = vec![
        ("telemetry.signal", route.signal),
        ("telemetry.surface", route.surface),
        ("outcome", outcome),
    ];
    attributes.extend_from_slice(more);
    REQUEST_COUNT.add(1.0, &attributes);
    REQUEST_DURATION.record(duration_ms.max(0.0), &attributes);
}
