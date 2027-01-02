//! `Telemetry` queue consumer (`QueueName::Telemetry`).
//!
//! Handles the jobs a Node.js server left (`TelemetryIngestJobData`) by their `type`. None holds
//! rows: what a job holds is read as what its `type` says it is, in the job's own project, and is
//! not stored when it is something else.
//!
//! - OpenTelemetry requests: `logs`, `traces`, `metrics` and `profiles`, also written `Logs` and so
//!   on, each as it was sent.
//! - What was read of another protocol's request ([`AcceptedBatch`]), which goes through this
//!   server's own ingest of that protocol.
//!
//! - Reads and decompresses staged payloads from Valkey `bodyKey` (`gzip`,
//!   `deflate`, `zstd`, or `identity`, bounded by `MAX_DECOMPRESSED_OTLP_BODY_BYTES`).
//! - Routes OTLP payloads (both protobuf and JSON) through `ou-telemetry`'s full
//!   [`OtlpIngestService`] pipeline (special parsers/repairs, drop filters,
//!   fail-closed scrub rules + Security Events vaults, log/trace/metric pipelines
//!   and LLM pricing, service resolution, project/service retention policies, and
//!   exception extraction) and drains the ephemeral job WAL synchronously into
//!   ClickHouse before acknowledging.
//! - Deletes `bodyKey` ONLY after ClickHouse persistence succeeds; preserves
//!   `bodyKey` on transient ClickHouse/PG/Valkey failures and fails cleanly into
//!   retry/DLQ on corrupt payloads instead of silently deleting staged bytes.
//! - Sets [`TELEMETRY_INSERT_BACKPRESSURE_KEY`] in Valkey/cache on ClickHouse
//!   storage refusal / outage so KEDA pauses autoscaling into an overloaded CH.

use crate::backlog::TELEMETRY_INSERT_BACKPRESSURE_KEY;
use crate::consumers::accepted_batches::{accepted_from, no_ingest, AcceptedBatch};
use crate::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::executors::support::ExecutorDeps;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use fred::interfaces::KeysInterface;
use ou_cache::{CacheBackend, LocalCacheBackend, PubSubBackend};
use ou_db_ch::{ClickHouseClient, ClickHouseError, WalConfig};
use ou_runtime::turns::out_of_the_way;
use ou_telemetry::auth::{
    AuthorizedIngest, BatchCount, BudgetSignal, InMemoryBudgetGate, InMemoryKeyStore,
    InMemoryQueueShedder, InMemoryRpmLimiter, IngestionBudgetGate, KeyLookup, QueueShedder,
    RpmRateLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::decompress::{
    decompress_payload_with_limit, parse_single_encoding, unpack_out_of_the_way, ContentEncoding,
    MAX_DECOMPRESSED_OTLP_BODY_BYTES, MAX_ZSTD_WINDOW_BYTES,
};
use ou_telemetry::otlp_http::{
    IngestProcessError, OtlpIngestService, PipelineConfigProvider,
    DEFAULT_HTTP_MAX_DECOMPRESSED_BYTES, DEFAULT_HTTP_MAX_WIRE_BYTES,
};
use ou_telemetry::pipeline_config::PgPipelineConfigProvider;
use ou_telemetry::pipelines::ScrubRuleStore;
use ou_telemetry::scrub_rules::PgScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::telemetry_config::TelemetryConfigVersions;
use ou_telemetry::ttl_cache::{CacheClock, SystemClock};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig, WalWriterError};
use serde_json::Value;
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use uuid::Uuid;

/// Queue-level handler name registered on `QueueName::Telemetry`.
pub const TELEMETRY_HANDLER_NAME: &str = "Telemetry";
/// Alternate explicit job name for telemetry processing.
pub const PROCESS_TELEMETRY_JOB_NAME: &str = "ProcessTelemetry";

/// Backpressure window (2 minutes, matching `BACKPRESSURE_WINDOW_MS` in TS).
pub const BACKPRESSURE_WINDOW: Duration = Duration::from_secs(120);

const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// What a job holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TelemetryKind {
    /// An OpenTelemetry request, as it was sent.
    Otlp(BudgetSignal),
    /// What a Node.js server had read of another protocol's request.
    Accepted,
}

/// Shared, lazily initialized `ou-telemetry` pipeline caches reused across jobs
/// on the same [`TelemetryConsumer`] instance.
struct TelemetryPipelineDeps {
    switch: Arc<TelemetryIngestionSwitch>,
    key_lookup: Arc<dyn KeyLookup>,
    rpm_limiter: Arc<dyn RpmRateLimiter>,
    shedder: Arc<dyn QueueShedder>,
    budget_gate: Arc<dyn IngestionBudgetGate>,
    scrub_store: Arc<dyn ScrubRuleStore>,
    pipeline_config: Arc<dyn PipelineConfigProvider>,
    service_resolver: Arc<TelemetryServiceResolver>,
    encryption_secret: String,
}

impl std::fmt::Debug for TelemetryPipelineDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryPipelineDeps")
            .finish_non_exhaustive()
    }
}

impl TelemetryPipelineDeps {
    fn build(deps: &ExecutorDeps) -> Self {
        let clock: Arc<dyn CacheClock> = Arc::new(SystemClock);
        let cache: Option<Arc<dyn CacheBackend>> =
            deps.valkey.clone().map(|v| v as Arc<dyn CacheBackend>);
        let pubsub: Option<Arc<dyn PubSubBackend>> =
            deps.valkey.clone().map(|v| v as Arc<dyn PubSubBackend>);
        let versions = Arc::new(TelemetryConfigVersions::new(
            cache.clone(),
            pubsub,
            Arc::clone(&clock),
        ));
        let scrub_store: Arc<dyn ScrubRuleStore> = Arc::new(PgScrubRuleStore::new(
            deps.pool.clone(),
            Arc::clone(&versions),
            Arc::clone(&clock),
        ));
        let pipeline_config: Arc<dyn PipelineConfigProvider> = Arc::new(
            PgPipelineConfigProvider::new(deps.pool.clone(), Arc::clone(&versions), clock),
        );
        let service_cache: Arc<dyn CacheBackend> =
            cache.unwrap_or_else(|| Arc::new(LocalCacheBackend::new(20_000)));
        let service_resolver = TelemetryServiceResolver::new(
            Arc::new(
                PgTelemetryServiceStore::new(deps.pool.clone()).with_valkey(deps.valkey.clone()),
            ),
            service_cache,
        );
        let service_resolver = Arc::new(service_resolver.with_names_told_by(versions));
        let encryption_secret = deps
            .env
            .get_non_empty("ENCRYPTION_SECRET")
            .unwrap_or_else(|| ou_config::DEFAULT_ENCRYPTION_SECRET.to_string());

        Self {
            switch: Arc::new(TelemetryIngestionSwitch::new(false)),
            key_lookup: Arc::new(InMemoryKeyStore::new()),
            rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
            shedder: Arc::new(InMemoryQueueShedder::new()),
            budget_gate: Arc::new(InMemoryBudgetGate::new()),
            scrub_store,
            pipeline_config,
            service_resolver,
            encryption_secret,
        }
    }

    fn build_otlp_service(&self, wal_writer: Arc<WalBatchWriter>) -> OtlpIngestService {
        self.service_resolver.hear_of_stacks_from(&wal_writer);
        OtlpIngestService {
            switch: Arc::clone(&self.switch),
            key_lookup: Arc::clone(&self.key_lookup),
            rpm_limiter: Arc::clone(&self.rpm_limiter),
            shedder: Arc::clone(&self.shedder),
            budget_gate: Arc::clone(&self.budget_gate),
            scrub_store: Arc::clone(&self.scrub_store),
            pipeline_config: Arc::clone(&self.pipeline_config),
            wal_writer,
            encryption_secret: self.encryption_secret.clone(),
            max_wire_bytes: DEFAULT_HTTP_MAX_WIRE_BYTES,
            max_decompressed_bytes: DEFAULT_HTTP_MAX_DECOMPRESSED_BYTES,
            service_resolver: Arc::clone(&self.service_resolver),
        }
    }
}

/// RAII temporary WAL directory scoped to a single job execution so failed
/// ClickHouse drains never leave orphan segments behind to duplicate on retry.
struct EphemeralWalDir(PathBuf);

impl EphemeralWalDir {
    fn create() -> Self {
        let dir = std::env::temp_dir().join(format!("ou-telemetry-job-{}", Uuid::new_v4()));
        Self(dir)
    }

    fn path(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for EphemeralWalDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct JobMetadata<'a> {
    project_id: &'a str,
    telemetry_type: &'a str,
    ingestion_key_id: &'a str,
    pinned_service_name: Option<String>,
    service_name_header: Option<String>,
    key_type: TelemetryIngestionKeyType,
    received_at: Option<DateTime<Utc>>,
}

/// Queue consumer for `QueueName::Telemetry`.
#[derive(Debug, Clone)]
pub struct TelemetryConsumer {
    deps: ExecutorDeps,
    pipeline: Arc<OnceLock<TelemetryPipelineDeps>>,
}

impl TelemetryConsumer {
    /// Creates a [`TelemetryConsumer`] backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self {
            deps,
            pipeline: Arc::new(OnceLock::new()),
        }
    }

    fn pipeline_deps(&self) -> &TelemetryPipelineDeps {
        self.pipeline
            .get_or_init(|| TelemetryPipelineDeps::build(&self.deps))
    }
}

#[async_trait]
impl WorkerJobHandler for TelemetryConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let data = unwrap_data(&ctx.payload);
        let Some(telemetry_type) = data.get("type").and_then(Value::as_str) else {
            tracing::warn!("Telemetry: dropping job missing 'type' field");
            return Ok(());
        };

        let Some(kind) = parse_telemetry_kind(telemetry_type) else {
            // Leave any staged `bodyKey` untouched in Valkey so a worker on the newer release
            // that understands this telemetry type can process it (`#5546`).
            return Err(HandlerError::UnknownToThisRelease {
                what: format!("telemetry of type \"{telemetry_type}\""),
            });
        };

        let body_key = data
            .get("bodyKey")
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty());
        let project_id = data
            .get("projectId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if project_id.trim().is_empty() {
            return Err(HandlerError::Failed(format!(
                "Telemetry ({telemetry_type}): the job names no project"
            )));
        }
        let meta = extract_job_metadata(data, telemetry_type, project_id);

        // Fail fast before any PG/service-resolution side effects if CH is absent.
        let Some(ch) = &self.deps.clickhouse else {
            record_clickhouse_backpressure(&self.deps).await;
            return Err(HandlerError::Failed(
                "Telemetry: ClickHouse client is not configured".to_string(),
            ));
        };

        // 1. Resolve raw payload bytes (either decompressed from Valkey `bodyKey`
        //    or serialized from inline fields). Never delete `bodyKey` before
        //    ClickHouse persistence succeeds.
        let (plain_bytes, inline_value) = if let Some(key) = body_key {
            let raw = read_staged_body(&self.deps, key).await?;
            let Some(bytes) = raw else {
                tracing::warn!(
                    body_key = key,
                    "Telemetry: staged bodyKey expired or missing; dropping"
                );
                return Ok(());
            };
            let encoding = resolve_content_encoding(data, &bytes)?;
            let unpack = |max_bytes| {
                decompress_payload_with_limit(&bytes, encoding, max_bytes, MAX_ZSTD_WINDOW_BYTES)
            };
            let unpacking =
                unpack_out_of_the_way(bytes.len(), MAX_DECOMPRESSED_OTLP_BODY_BYTES, unpack);
            let plain = unpacking.await.map_err(|err| {
                HandlerError::failed_because(format!(
                    "Telemetry ({telemetry_type}): staged payload decompression failed for {key}: {err}"
                ), &err)
            })?;
            (Some(plain), None)
        } else {
            (None, inline_payload_for_type(telemetry_type, data).cloned())
        };

        let pipeline = self.pipeline_deps();

        let payload_input = TelemetryPayloadInput {
            data,
            plain_bytes: plain_bytes.as_deref(),
            inline_value: inline_value.as_ref(),
        };

        // 2. OpenTelemetry requests run through the full `ou-telemetry` ingest pipeline, and what a
        //    Node.js server read of another protocol's request through this server's own ingest.
        match kind {
            TelemetryKind::Otlp(signal) => {
                self.ingest_otlp(ch, pipeline, signal, &meta, &payload_input)
                    .await?;
            }
            TelemetryKind::Accepted => {
                self.store_accepted(ch, pipeline, &meta, &payload_input)
                    .await?;
            }
        }

        // 3. Reclaim staged `bodyKey` ONLY after ClickHouse persistence succeeded.
        if let Some(key) = body_key {
            delete_staged_body(&self.deps, key).await;
        }
        Ok(())
    }
}

struct TelemetryPayloadInput<'a> {
    data: &'a Value,
    plain_bytes: Option<&'a [u8]>,
    inline_value: Option<&'a Value>,
}

impl TelemetryConsumer {
    /// Stores the batch of a job in which a Node.js server left what it had read of a request.
    async fn store_accepted(
        &self,
        ch: &ClickHouseClient,
        pipeline: &TelemetryPipelineDeps,
        meta: &JobMetadata<'_>,
        input: &TelemetryPayloadInput<'_>,
    ) -> Result<(), HandlerError> {
        let refused = |why: String| {
            let telemetry_type = meta.telemetry_type;
            HandlerError::Failed(format!("Telemetry ({telemetry_type}): {why}"))
        };
        let staged = input.plain_bytes;
        let read = || staged.map(serde_json::from_slice::<Value>).transpose();
        let staged = out_of_the_way(staged.map_or(0, <[u8]>::len), read)
            .await
            .map_err(|err| refused(format!("malformed staged JSON payload: {err}")))?;
        let Some(payload) = staged.as_ref().or(input.inline_value) else {
            return Ok(());
        };
        let (source, body) = accepted_from(meta.telemetry_type, payload)
            .ok_or_else(|| refused("the job holds no batch of this type".to_string()))?;
        let ingest = self
            .deps
            .accepted_batches
            .as_ref()
            .ok_or_else(|| no_ingest(meta.telemetry_type))?;
        let wal_dir = EphemeralWalDir::create();
        let wal_writer = open_job_wal(&wal_dir, meta)?;
        let batch = AcceptedBatch {
            source,
            project_id: meta.project_id.to_string(),
            pinned_service_name: meta.pinned_service_name.clone(),
            service_name: meta.service_name_header.clone(),
            body,
        };
        let otlp = Arc::new(pipeline.build_otlp_service(Arc::clone(&wal_writer)));
        let stored = ingest.store(batch, otlp).await;
        stored.map_err(|err| refused(format!("the batch could not be stored: {err}")))?;
        drain_job_wal(&self.deps, ch, &wal_writer, meta).await
    }

    /// Ingests the OpenTelemetry request of a job as one that arrives now.
    async fn ingest_otlp(
        &self,
        ch: &ClickHouseClient,
        pipeline: &TelemetryPipelineDeps,
        signal: BudgetSignal,
        meta: &JobMetadata<'_>,
        input: &TelemetryPayloadInput<'_>,
    ) -> Result<(), HandlerError> {
        let TelemetryPayloadInput {
            data,
            plain_bytes,
            inline_value,
        } = *input;
        let (payload_bytes, is_protobuf) = match (plain_bytes, inline_value) {
            (Some(bytes), _) => (Cow::Borrowed(bytes), detect_protobuf(data, bytes)),
            (None, Some(val)) => {
                let encoded = serde_json::to_vec(val).map_err(|err| {
                    HandlerError::failed_because(
                        format!(
                            "Telemetry ({}): failed to serialize inline OTLP payload: {err}",
                            meta.telemetry_type
                        ),
                        &err,
                    )
                })?;
                (Cow::Owned(encoded), false)
            }
            (None, None) => return Ok(()),
        };
        ingest_otlp_payload(
            &self.deps,
            pipeline,
            ch,
            signal,
            is_protobuf,
            &payload_bytes,
            meta,
        )
        .await
    }
}

async fn ingest_otlp_payload(
    deps: &ExecutorDeps,
    pipeline: &TelemetryPipelineDeps,
    ch: &ClickHouseClient,
    signal: BudgetSignal,
    is_protobuf: bool,
    plain_bytes: &[u8],
    meta: &JobMetadata<'_>,
) -> Result<(), HandlerError> {
    let wal_dir = EphemeralWalDir::create();
    let wal_writer = open_job_wal(&wal_dir, meta)?;
    let otlp_service = pipeline.build_otlp_service(Arc::clone(&wal_writer));
    let authorized = AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            project_id: meta.project_id.to_string(),
            ingestion_key_id: meta.ingestion_key_id.to_string(),
            key_type: meta.key_type,
            is_enabled: true,
            expires_at: None,
            allowed_origins: Vec::new(),
            pinned_service_name: meta.pinned_service_name.clone(),
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: BatchCount {
            bytes: u64::try_from(plain_bytes.len()).unwrap_or(u64::MAX),
            charge: None,
        },
    };

    if let Err(err) = otlp_service
        .ingest_decoded_signal_at(
            &authorized,
            signal,
            is_protobuf,
            plain_bytes,
            meta.service_name_header.as_deref(),
            meta.received_at,
        )
        .await
    {
        if let IngestProcessError::Wal(ref wal_err) = err {
            if is_wal_storage_refusal(wal_err) {
                record_clickhouse_backpressure(deps).await;
            }
        }
        return Err(HandlerError::failed_because(
            format!(
                "Telemetry ({}): OTLP ingest failed: {err}",
                meta.telemetry_type
            ),
            &err,
        ));
    }

    drain_job_wal(deps, ch, &wal_writer, meta).await
}

/// The WAL of one job, in `wal_dir`.
fn open_job_wal(
    wal_dir: &EphemeralWalDir,
    meta: &JobMetadata<'_>,
) -> Result<Arc<WalBatchWriter>, HandlerError> {
    let mut wal_cfg = WalConfig::new(wal_dir.path());
    wal_cfg.fsync_on_write = false;
    let mut batcher_cfg = WalBatcherConfig::new(wal_cfg);
    batcher_cfg.durable_commit_on_accept = false;
    let wal_writer = WalBatchWriter::open(batcher_cfg).map_err(|err| {
        HandlerError::failed_because(
            format!(
                "Telemetry ({}): failed to open ephemeral job WAL: {err}",
                meta.telemetry_type
            ),
            &err,
        )
    })?;
    Ok(Arc::new(wal_writer))
}

/// Stores in ClickHouse what a job's ingest wrote to its WAL.
async fn drain_job_wal(
    deps: &ExecutorDeps,
    ch: &ClickHouseClient,
    wal_writer: &WalBatchWriter,
    meta: &JobMetadata<'_>,
) -> Result<(), HandlerError> {
    if let Err(err) = wal_writer.flush_and_drain(ch).await {
        if is_wal_storage_refusal(&err) {
            record_clickhouse_backpressure(deps).await;
        }
        return Err(HandlerError::failed_because(
            format!(
                "Telemetry ({}): ClickHouse drain failed: {err}",
                meta.telemetry_type
            ),
            &err,
        ));
    }

    let stats = wal_writer.stats();
    if stats.dead_letter_records > 0 {
        return Err(HandlerError::Failed(format!(
            "Telemetry ({}): ClickHouse permanently rejected {} batch(es)",
            meta.telemetry_type, stats.dead_letter_records
        )));
    }

    Ok(())
}

fn parse_telemetry_kind(telemetry_type: &str) -> Option<TelemetryKind> {
    match telemetry_type {
        "Logs" | "logs" => Some(TelemetryKind::Otlp(BudgetSignal::Logs)),
        "Traces" | "traces" => Some(TelemetryKind::Otlp(BudgetSignal::Traces)),
        "Metrics" | "metrics" => Some(TelemetryKind::Otlp(BudgetSignal::Metrics)),
        "Profiles" | "profiles" => Some(TelemetryKind::Otlp(BudgetSignal::Profiles)),
        "syslog"
        | "syslog-staged"
        | "fluentlogs"
        | "fluentlogs-staged"
        | "security-events"
        | "security-events-staged"
        | "kubernetes-cost-ingest"
        | "kubernetes-cost-ingest-staged"
        | "product-analytics-events" => Some(TelemetryKind::Accepted),
        _ => None,
    }
}

fn extract_job_metadata<'a>(
    data: &'a Value,
    telemetry_type: &'a str,
    project_id: &'a str,
) -> JobMetadata<'a> {
    let ingestion_key_id = data
        .get("telemetryIngestionKeyId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let pinned_service_name = data
        .get("pinnedServiceName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let service_name_header = data
        .get("serviceName")
        .and_then(Value::as_str)
        .or_else(|| request_header_ignore_case(data, "x-oneuptime-service-name"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let key_type = if data.get("isMobileKey").and_then(Value::as_bool) == Some(true) {
        TelemetryIngestionKeyType::Mobile
    } else if data.get("isBrowserKey").and_then(Value::as_bool) == Some(true) {
        TelemetryIngestionKeyType::Browser
    } else {
        TelemetryIngestionKeyType::Server
    };
    let received_at = data
        .get("ingestionTimestamp")
        .or_else(|| data.get("receivedAt"))
        .and_then(parse_job_timestamp);
    JobMetadata {
        project_id,
        telemetry_type,
        ingestion_key_id,
        pinned_service_name,
        service_name_header,
        key_type,
        received_at,
    }
}

/// Parses an ingest arrival timestamp from a queued job payload (`ingestionTimestamp` or
/// `receivedAt`), accepting RFC 3339 strings or positive epoch milliseconds.
fn parse_job_timestamp(value: &Value) -> Option<DateTime<Utc>> {
    match value {
        Value::String(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            DateTime::parse_from_rfc3339(trimmed)
                .ok()
                .map(|dt| dt.with_timezone(&Utc))
                .filter(|dt| dt.timestamp_millis() > 0)
        }
        Value::Number(num) => num
            .as_i64()
            .filter(|ms| *ms > 0)
            .and_then(DateTime::from_timestamp_millis),
        _ => None,
    }
}

fn request_header_ignore_case<'a>(data: &'a Value, header_name: &str) -> Option<&'a str> {
    let headers = data.get("requestHeaders").and_then(Value::as_object)?;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case(header_name) {
            if let Some(s) = v.as_str() {
                return Some(s);
            }
        }
    }
    None
}

fn resolve_content_encoding(data: &Value, raw: &[u8]) -> Result<ContentEncoding, HandlerError> {
    let explicit = data
        .get("contentEncoding")
        .and_then(Value::as_str)
        .or_else(|| data.get("bodyEncoding").and_then(Value::as_str))
        .or_else(|| request_header_ignore_case(data, "content-encoding"))
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(enc) = explicit {
        // What a Node.js server says of a body that is not coded.
        if enc.eq_ignore_ascii_case("none") {
            return Ok(ContentEncoding::Identity);
        }
        return parse_single_encoding(enc).map_err(|err| {
            HandlerError::failed_because(
                format!("Telemetry: unsupported contentEncoding '{enc}': {err}"),
                &err,
            )
        });
    }

    if raw.starts_with(&[0x1f, 0x8b]) {
        Ok(ContentEncoding::Gzip)
    } else if raw.starts_with(&ZSTD_MAGIC) {
        Ok(ContentEncoding::Zstd)
    } else {
        Ok(ContentEncoding::Identity)
    }
}

fn detect_protobuf(data: &Value, plain_bytes: &[u8]) -> bool {
    if let Some(fmt) = data.get("bodyFormat").and_then(Value::as_str) {
        let trimmed = fmt.trim();
        if trimmed.eq_ignore_ascii_case("protobuf") {
            return true;
        }
        if trimmed.eq_ignore_ascii_case("json") {
            return false;
        }
    }

    if let Some(ct) = data
        .get("contentType")
        .and_then(Value::as_str)
        .or_else(|| request_header_ignore_case(data, "content-type"))
    {
        let lower = ct.to_ascii_lowercase();
        if lower.contains("protobuf") {
            return true;
        }
        if lower.contains("json") {
            return false;
        }
    }

    match plain_bytes.iter().find(|b| !b.is_ascii_whitespace()) {
        Some(b'{' | b'[') => false,
        Some(_) => true,
        None => false,
    }
}

fn inline_payload_for_type<'a>(telemetry_type: &str, data: &'a Value) -> Option<&'a Value> {
    match telemetry_type {
        "product-analytics-events" => data.get("productAnalyticsEvents"),
        "kubernetes-cost-ingest" => data
            .get("kubernetesCostIngest")
            .and_then(|v| v.get("costPayload").or(Some(v))),
        _ => data.get("requestBody").or_else(|| data.get("body")),
    }
}

fn is_wal_storage_refusal(err: &WalWriterError) -> bool {
    match err {
        WalWriterError::Backpressure { .. } => true,
        WalWriterError::Storage(ch_err) => is_storage_refusal(ch_err),
        WalWriterError::TooManyPastDays(_) | WalWriterError::Serialize(_) => false,
    }
}

fn is_storage_refusal(err: &ClickHouseError) -> bool {
    match err {
        ClickHouseError::Timeout(_)
        | ClickHouseError::Backpressure { .. }
        | ClickHouseError::Away(_) => true,
        ClickHouseError::Http(msg) => {
            let upper = msg.to_ascii_uppercase();
            upper.contains("TOO_MANY_PARTS")
                || upper.contains("TOO_MANY_SIMULTANEOUS_QUERIES")
                || upper.contains("MEMORY_LIMIT_EXCEEDED")
                || upper.contains("OVERCOMMIT")
                || upper.contains("HTTP 5")
                || upper.contains("HTTP 429")
                || upper.contains("CONNECTION")
                || upper.contains("REFUSED")
                || upper.contains("ERROR SENDING REQUEST")
                || upper.contains("TIMED OUT")
        }
        _ => false,
    }
}

/// Sets `TELEMETRY_INSERT_BACKPRESSURE_KEY` in cache for 2 minutes so KEDA
/// excludes bulk ClickHouse insert queues while ClickHouse is pushing back.
async fn record_clickhouse_backpressure(deps: &ExecutorDeps) {
    let now_ms = Utc::now().timestamp_millis().to_string();
    if let Err(err) = deps
        .cache
        .set(
            TELEMETRY_INSERT_BACKPRESSURE_KEY,
            now_ms,
            BACKPRESSURE_WINDOW,
        )
        .await
    {
        tracing::debug!(error = %err, "Failed to record ClickHouse insert backpressure key");
    }
}

/// Reads raw staged bytes from Valkey (binary-safe via `fred`) or `deps.cache`.
async fn read_staged_body(deps: &ExecutorDeps, key: &str) -> Result<Option<Vec<u8>>, HandlerError> {
    if let Some(valkey) = &deps.valkey {
        let bytes: Option<Vec<u8>> = valkey.client().get(key).await.map_err(|err| {
            HandlerError::failed_because(format!("Valkey read failed for {key}: {err}"), &err)
        })?;
        return Ok(bytes);
    }
    let text = deps.cache.get(key).await.map_err(|err| {
        HandlerError::failed_because(format!("Cache read failed for {key}: {err}"), &err)
    })?;
    Ok(text.map(String::into_bytes))
}

/// Best-effort deletion of staged `bodyKey` from Valkey / cache.
async fn delete_staged_body(deps: &ExecutorDeps, key: &str) {
    if let Some(valkey) = &deps.valkey {
        let _: Result<i64, _> = valkey.client().del(key).await;
    } else {
        let _ = deps.cache.delete(key).await;
    }
}

fn unwrap_data(payload: &Value) -> &Value {
    if payload.get("jobName").is_some() {
        if let Some(inner) = payload.get("data").filter(|v| v.is_object()) {
            return inner;
        }
    }
    payload
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::JobDeadline;
    use crate::queues::QueueName;
    use crate::test_helpers::{seed_row, test_deps, unreachable_ch_client};
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use ou_cache::ValkeyCacheBackend;
    use serde_json::json;
    use std::io::Write;

    #[test]
    fn telemetry_consumer_pure_helpers_cover_all_types_and_encodings() {
        assert_eq!(
            parse_telemetry_kind("Logs"),
            Some(TelemetryKind::Otlp(BudgetSignal::Logs))
        );
        assert_eq!(
            parse_telemetry_kind("traces"),
            Some(TelemetryKind::Otlp(BudgetSignal::Traces))
        );
        assert_eq!(
            parse_telemetry_kind("Metrics"),
            Some(TelemetryKind::Otlp(BudgetSignal::Metrics))
        );
        assert_eq!(
            parse_telemetry_kind("profiles"),
            Some(TelemetryKind::Otlp(BudgetSignal::Profiles))
        );
        for telemetry_type in [
            "syslog-staged",
            "fluentlogs",
            "security-events-staged",
            "kubernetes-cost-ingest",
            "product-analytics-events",
        ] {
            assert_eq!(
                parse_telemetry_kind(telemetry_type),
                Some(TelemetryKind::Accepted),
                "{telemetry_type}"
            );
        }
        assert_eq!(parse_telemetry_kind("UnknownKind"), None);

        let mobile_val = json!({
            "telemetryIngestionKeyId": "k1",
            "pinnedServiceName": "  checkout ",
            "isMobileKey": true,
            "requestHeaders": { "X-OneUptime-Service-Name": "hdr-svc" }
        });
        let mobile_meta = extract_job_metadata(&mobile_val, "Logs", "proj-1");
        assert_eq!(mobile_meta.key_type, TelemetryIngestionKeyType::Mobile);
        assert_eq!(mobile_meta.pinned_service_name.as_deref(), Some("checkout"));
        assert_eq!(mobile_meta.service_name_header.as_deref(), Some("hdr-svc"));

        let browser_val = json!({ "isBrowserKey": true });
        let browser_meta = extract_job_metadata(&browser_val, "Logs", "proj-1");
        assert_eq!(browser_meta.key_type, TelemetryIngestionKeyType::Browser);

        let server_val = json!({});
        let server_meta = extract_job_metadata(&server_val, "Logs", "proj-1");
        assert_eq!(server_meta.key_type, TelemetryIngestionKeyType::Server);

        assert!(matches!(
            resolve_content_encoding(&json!({}), &[0x1f, 0x8b, 0x08]),
            Ok(ContentEncoding::Gzip)
        ));
        assert!(matches!(
            resolve_content_encoding(&json!({}), &ZSTD_MAGIC),
            Ok(ContentEncoding::Zstd)
        ));
        assert!(matches!(
            resolve_content_encoding(&json!({}), b"{}"),
            Ok(ContentEncoding::Identity)
        ));
        assert!(matches!(
            resolve_content_encoding(&json!({ "contentEncoding": "gzip" }), b"{}"),
            Ok(ContentEncoding::Gzip)
        ));
        assert!(resolve_content_encoding(&json!({ "bodyEncoding": "lz4-bogus" }), b"{}").is_err());

        assert!(detect_protobuf(&json!({ "bodyFormat": "protobuf" }), b"{}"));
        assert!(!detect_protobuf(
            &json!({ "bodyFormat": "json" }),
            &[0x0a, 0x01]
        ));
        assert!(detect_protobuf(
            &json!({ "contentType": "application/x-protobuf" }),
            b"{}"
        ));
        assert!(!detect_protobuf(
            &json!({ "requestHeaders": { "Content-Type": "application/json" } }),
            &[0x0a, 0x01]
        ));
        assert!(!detect_protobuf(&json!({}), b"  {\"a\":1}"));
        assert!(detect_protobuf(&json!({}), &[0x0a, 0x02]));
        assert!(!detect_protobuf(&json!({}), b""));

        assert!(inline_payload_for_type(
            "product-analytics-events",
            &json!({ "productAnalyticsEvents": {} })
        )
        .is_some());
        assert_eq!(
            inline_payload_for_type(
                "kubernetes-cost-ingest",
                &json!({ "kubernetesCostIngest": { "costPayload": { "allocations": [] } } })
            ),
            Some(&json!({ "allocations": [] }))
        );
        assert!(inline_payload_for_type("Logs", &json!({ "requestBody": {} })).is_some());
        assert!(inline_payload_for_type("Logs", &json!({ "rows": [] })).is_none());

        assert!(is_storage_refusal(&ClickHouseError::Timeout(
            "timed out".into()
        )));
        assert!(is_storage_refusal(&ClickHouseError::Http(
            "HTTP 503 TOO_MANY_PARTS".into()
        )));
        assert!(!is_storage_refusal(&ClickHouseError::Http(
            "HTTP 400 syntax error".into()
        )));
        assert!(is_wal_storage_refusal(&WalWriterError::Storage(
            ClickHouseError::Http("connection refused".into())
        )));

        assert_eq!(
            unwrap_data(&json!({ "jobName": "Telemetry", "data": { "type": "Logs" } }))["type"],
            "Logs"
        );
        assert_eq!(unwrap_data(&json!({ "type": "Traces" }))["type"], "Traces");
    }

    #[test]
    fn extract_job_metadata_reads_batch_arrival_timestamp() {
        let iso = "2026-10-09T23:06:25.123Z";
        let iso_payload = json!({ "ingestionTimestamp": iso });
        let from_iso = extract_job_metadata(&iso_payload, "Metrics", "p1");
        assert_eq!(
            from_iso.received_at.map(|dt| dt.timestamp_millis()),
            DateTime::parse_from_rfc3339(iso)
                .ok()
                .map(|dt| dt.timestamp_millis())
        );

        let epoch_ms = 1_760_051_185_123_i64;
        let num_payload = json!({ "ingestionTimestamp": epoch_ms });
        let from_num = extract_job_metadata(&num_payload, "Metrics", "p1");
        assert_eq!(
            from_num.received_at.map(|dt| dt.timestamp_millis()),
            Some(epoch_ms)
        );

        let fallback_payload = json!({ "receivedAt": iso });
        let from_fallback = extract_job_metadata(&fallback_payload, "Metrics", "p1");
        assert!(from_fallback.received_at.is_some());

        for invalid in [
            json!({}),
            json!({ "ingestionTimestamp": "" }),
            json!({ "ingestionTimestamp": "not-a-date" }),
            json!({ "ingestionTimestamp": "1970-01-01T00:00:00Z" }),
            json!({ "ingestionTimestamp": 0 }),
            json!({ "ingestionTimestamp": -1000 }),
        ] {
            let meta = extract_job_metadata(&invalid, "Metrics", "p1");
            assert_eq!(meta.received_at, None, "input: {invalid}");
        }
    }

    #[tokio::test]
    async fn live_pg_ch_valkey_telemetry_consumer_handles_staged_otlp_and_backpressure(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
        let valkey_url = ou_testkit::or_skip!(std::env::var("OU_TEST_VALKEY_URL").ok());
        let vk = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);

        let project_id = Uuid::new_v4();
        seed_row(
            &pool,
            &project_id.to_string(),
            "Project",
            json!({ "_id": project_id, "name": "Tel Proj", "slug": "tel-proj" }),
        )
        .await?;

        // 1. Missing ClickHouse client -> records backpressure key and returns error!
        let deps_no_ch = test_deps(pool.clone());
        let consumer_no_ch = TelemetryConsumer::new(deps_no_ch.clone());
        // Missing type -> dropped cleanly even without CH.
        consumer_no_ch
            .run(WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({}),
                JobDeadline::none(),
            ))
            .await?;
        // Unknown type -> handed back for a newer release without burning attempts (#5546).
        let unknown_res = consumer_no_ch
            .run(WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({ "type": "TotallyUnknown" }),
                JobDeadline::none(),
            ))
            .await;
        assert_eq!(
            unknown_res,
            Err(HandlerError::UnknownToThisRelease {
                what: "telemetry of type \"TotallyUnknown\"".to_string(),
            })
        );
        // Known type without CH -> error + backpressure set in cache!
        assert!(consumer_no_ch
            .run(WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({ "type": "Logs", "projectId": project_id.to_string() }),
                JobDeadline::none(),
            ))
            .await
            .is_err());
        assert!(deps_no_ch
            .cache
            .get(TELEMETRY_INSERT_BACKPRESSURE_KEY)
            .await?
            .is_some());

        // 2. Full deps with live PG + live ClickHouse + live Valkey.
        let deps = test_deps(pool.clone())
            .with_clickhouse(ch.clone())
            .with_valkey(Arc::clone(&vk));
        let consumer = TelemetryConsumer::new(deps.clone());

        // Missing staged bodyKey -> dropped Ok.
        let missing_key = format!("test:tel:missing:{}", Uuid::new_v4());
        consumer
            .run(WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({ "type": "Logs", "projectId": project_id.to_string(), "bodyKey": missing_key }),
                JobDeadline::none(),
            ))
            .await?;

        // Corrupt gzip staged bodyKey -> returns Err AND keeps bodyKey intact!
        let bad_key = format!("test:tel:corrupt:{}", Uuid::new_v4());
        let _: () = vk
            .client()
            .set(&bad_key, vec![0x1f_u8, 0x8b, 0x00, 0xff], None, None, false)
            .await?;
        assert!(consumer
            .run(WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({
                    "type": "Logs",
                    "projectId": project_id.to_string(),
                    "bodyKey": bad_key,
                    "contentEncoding": "gzip",
                }),
                JobDeadline::none(),
            ))
            .await
            .is_err());
        assert!(read_staged_body(&deps, &bad_key).await?.is_some());
        delete_staged_body(&deps, &bad_key).await;

        // Unknown telemetry type -> returns UnknownToThisRelease AND keeps staged bodyKey intact!
        let future_key = format!("test:tel:future:{}", Uuid::new_v4());
        let _: () = vk
            .client()
            .set(&future_key, b"future-payload".to_vec(), None, None, false)
            .await?;
        assert_eq!(
            consumer
                .run(WorkerJobContext::new(
                    TELEMETRY_HANDLER_NAME,
                    QueueName::Telemetry,
                    json!({
                        "type": "future-signal",
                        "projectId": project_id.to_string(),
                        "bodyKey": future_key,
                    }),
                    JobDeadline::none(),
                ))
                .await,
            Err(HandlerError::UnknownToThisRelease {
                what: "telemetry of type \"future-signal\"".to_string(),
            })
        );
        assert_eq!(
            read_staged_body(&deps, &future_key).await?,
            Some(b"future-payload".to_vec()),
            "unknown telemetry type must keep staged bodyKey in Valkey for a newer worker"
        );
        delete_staged_body(&deps, &future_key).await;

        // Staged gzip OTLP Logs JSON -> persists to LogItemV3 and deletes staged key!
        let now_ns = Utc::now().timestamp_nanos_opt().unwrap_or(0).to_string();
        let otlp_logs = json!({
            "resourceLogs": [{
                "resource": { "attributes": [{ "key": "service.name", "value": { "stringValue": "worker-consumer-svc" } }] },
                "scopeLogs": [{
                    "logRecords": [{
                        "timeUnixNano": now_ns,
                        "severityNumber": 9,
                        "severityText": "INFO",
                        "body": { "stringValue": "staged gzip log from telemetry consumer test" }
                    }]
                }]
            }]
        });
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&serde_json::to_vec(&otlp_logs)?)?;
        let gz_bytes = gz.finish()?;
        let ok_key = format!("test:tel:gzip:{}", Uuid::new_v4());
        let _: () = vk
            .client()
            .set(&ok_key, gz_bytes, None, None, false)
            .await?;
        consumer
            .run(WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({
                    "jobName": "Telemetry",
                    "data": {
                        "type": "Logs",
                        "projectId": project_id.to_string(),
                        "bodyKey": ok_key,
                    }
                }),
                JobDeadline::none(),
            ))
            .await?;
        assert!(read_staged_body(&deps, &ok_key).await?.is_none());

        // Also test inline requestBody fallback without Valkey staging.
        consumer
            .run(WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({
                    "type": "Logs",
                    "projectId": project_id.to_string(),
                    "requestBody": otlp_logs,
                }),
                JobDeadline::none(),
            ))
            .await?;

        // Inline OTLP Traces missing projectId -> returns error.
        assert!(consumer
            .run(WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({ "type": "Traces", "requestBody": { "resourceSpans": [] } }),
                JobDeadline::none(),
            ))
            .await
            .is_err());

        // A job with no body at all.
        consumer
            .run(WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({ "type": "Metrics", "projectId": project_id.to_string() }),
                JobDeadline::none(),
            ))
            .await?;

        // 3. Unreachable ClickHouse -> errors, sets backpressure, and preserves staged bodyKey!
        let bad_ch = unreachable_ch_client()?;
        let deps_bad_ch = test_deps(pool.clone()).with_clickhouse(bad_ch);
        let kept_key = format!("test:tel:kept:{}", Uuid::new_v4());
        deps_bad_ch
            .cache
            .set(&kept_key, otlp_logs.to_string(), Duration::from_secs(60))
            .await?;
        let consumer_bad_ch = TelemetryConsumer::new(deps_bad_ch.clone());
        assert!(consumer_bad_ch
            .run(WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({
                    "type": "logs",
                    "projectId": project_id.to_string(),
                    "bodyKey": kept_key,
                }),
                JobDeadline::none(),
            ))
            .await
            .is_err());
        assert!(deps_bad_ch.cache.get(&kept_key).await?.is_some());
        assert!(deps_bad_ch
            .cache
            .get(TELEMETRY_INSERT_BACKPRESSURE_KEY)
            .await?
            .is_some());
        Ok(())
    }

    #[tokio::test]
    async fn a_body_that_lists_rows_is_no_request_and_none_of_them_is_stored(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let tables = ["LogItemV3", "SpanItemV3", "MetricItemV3", "ProfileItemV3"];
        let (_ch_db, ch) =
            ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&tables).await?);
        let (project, other) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
        let named = json!({ "_id": project, "name": "Acme", "slug": "acme" });
        seed_row(&pool, &project, "Project", named).await?;
        let consumer = TelemetryConsumer::new(test_deps(pool).with_clickhouse(ch.clone()));
        let run = |telemetry_type: &str, body: &Value| {
            consumer.run(WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({ "type": telemetry_type, "projectId": project, "requestBody": body }),
                JobDeadline::none(),
            ))
        };

        let row = json!({ "projectId": other, "body": "password=hunter2", "name": "one" });
        let bodies = [
            json!([row]),
            json!({ "rows": [row] }),
            json!({ "events": [row] }),
            json!({ "allocations": [row] }),
        ];
        for body in &bodies {
            for telemetry_type in ["logs", "traces", "metrics", "profiles"] {
                // One that is an object is a request in which nothing was sent.
                let ran = run(telemetry_type, body).await;
                assert_eq!(ran.is_err(), body.is_array(), "{telemetry_type} {body}");
            }
            for telemetry_type in ["syslog", "fluentlogs"] {
                let ran = run(telemetry_type, body).await;
                assert!(ran.is_err(), "{telemetry_type} {body}");
            }
        }
        for table in tables {
            let sql = format!("SELECT toString(count()) AS rows FROM {table}");
            let counted: Vec<Value> = ch.query_json_rows(&sql).await?;
            assert_eq!(counted, [json!({ "rows": "0" })], "{table}");
        }
        Ok(())
    }
}
