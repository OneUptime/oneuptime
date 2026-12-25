//! `Telemetry` queue consumer (`QueueName::Telemetry`).
//!
//! Handles `TelemetryIngestJobData` by `type`:
//! `Logs`, `Traces`, `Metrics`, `Profiles`, `Syslog`, `SyslogStaged`,
//! `SecurityEvents`, `SecurityEventsStaged`, `FluentLogs`, `FluentLogsStaged`,
//! `KubernetesCostIngest`, `KubernetesCostIngestStaged`, and
//! `ProductAnalyticsEvents` (matching both PascalCase and Node's lowercase/kebab
//! wire spellings).
//!
//! - Reads and decompresses staged payloads from Valkey `bodyKey` (`gzip`,
//!   `deflate`, `zstd`, or `identity`, bounded by `MAX_DECOMPRESSED_OTLP_BODY_BYTES`).
//! - Routes OTLP payloads (both protobuf and JSON) through `ou-telemetry`'s full
//!   [`OtlpIngestService`] pipeline (special parsers/repairs, drop filters,
//!   fail-closed scrub rules + Security Events vaults, log/trace/metric pipelines
//!   and LLM pricing, service resolution, project/service retention policies, and
//!   exception extraction) and drains the ephemeral job WAL synchronously into
//!   ClickHouse before acknowledging.
//! - Resolves real project retention policies for pre-normalized row batches
//!   rather than hardcoding 15 days.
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
use chrono::Utc;
use fred::interfaces::KeysInterface;
use ou_cache::{CacheBackend, LocalCacheBackend, PubSubBackend};
use ou_db_ch::{ClickHouseClient, ClickHouseError, WalConfig};
use ou_telemetry::auth::{
    AuthorizedIngest, BatchCount, BudgetSignal, InMemoryBudgetGate, InMemoryKeyStore,
    InMemoryQueueShedder, InMemoryRpmLimiter, IngestionBudgetGate, KeyLookup, QueueShedder,
    RpmRateLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::decompress::{
    decompress_payload_with_limit, parse_single_encoding, ContentEncoding,
    MAX_DECOMPRESSED_OTLP_BODY_BYTES, MAX_ZSTD_WINDOW_BYTES,
};
use ou_telemetry::otlp_codec::format_retention_date;
use ou_telemetry::otlp_http::{
    IngestProcessError, OtlpIngestService, PipelineConfigProvider,
    DEFAULT_HTTP_MAX_DECOMPRESSED_BYTES, DEFAULT_HTTP_MAX_WIRE_BYTES,
};
use ou_telemetry::pipeline_config::PgPipelineConfigProvider;
use ou_telemetry::pipelines::ScrubRuleStore;
use ou_telemetry::scrub_rules::PgScrubRuleStore;
use ou_telemetry::service_resolution::{
    resolve_telemetry_retention_days, PgTelemetryServiceStore, TelemetryPillar,
    TelemetryServiceResolver,
};
use ou_telemetry::telemetry_config::TelemetryConfigVersions;
use ou_telemetry::ttl_cache::{CacheClock, SystemClock};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig, WalWriterError};
use serde_json::{Map, Value};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TelemetryKind {
    Otlp(BudgetSignal),
    LogOrRows,
    RowsOnly {
        table: &'static str,
        pillar: TelemetryPillar,
        signal: BudgetSignal,
    },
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
            PgPipelineConfigProvider::new(deps.pool.clone(), versions, clock),
        );
        let service_cache: Arc<dyn CacheBackend> =
            cache.unwrap_or_else(|| Arc::new(LocalCacheBackend::new(20_000)));
        let service_resolver = Arc::new(TelemetryServiceResolver::new(
            Arc::new(
                PgTelemetryServiceStore::new(deps.pool.clone()).with_valkey(deps.valkey.clone()),
            ),
            service_cache,
        ));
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
            return Err(HandlerError::Failed(format!(
                "Unknown telemetry type: {telemetry_type}"
            )));
        };

        let body_key = data
            .get("bodyKey")
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty());
        let project_id = data
            .get("projectId")
            .and_then(Value::as_str)
            .unwrap_or_default();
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
            let plain = decompress_payload_with_limit(
                &bytes,
                encoding,
                MAX_DECOMPRESSED_OTLP_BODY_BYTES,
                MAX_ZSTD_WINDOW_BYTES,
            )
            .map_err(|err| {
                HandlerError::Failed(format!(
                    "Telemetry ({telemetry_type}): staged payload decompression failed for {key}: {err}"
                ))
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

        // 2. Dispatch: OTLP protobuf/JSON payloads run through the full `ou-telemetry`
        //    ingest pipeline; what a Node.js server read of another protocol's request goes
        //    through this server's own ingest; pre-normalized row arrays resolve real project
        //    retention.
        match kind {
            TelemetryKind::LogOrRows | TelemetryKind::RowsOnly { .. }
                if self
                    .store_accepted(ch, pipeline, &meta, &payload_input)
                    .await? => {}
            TelemetryKind::Otlp(signal) => {
                self.handle_otlp_or_rows(ch, pipeline, signal, &meta, &payload_input)
                    .await?;
            }
            TelemetryKind::LogOrRows => {
                self.handle_otlp_or_rows(ch, pipeline, BudgetSignal::Logs, &meta, &payload_input)
                    .await?;
            }
            TelemetryKind::RowsOnly {
                table,
                pillar,
                signal,
            } => {
                let parsed = resolve_json_payload(
                    telemetry_type,
                    plain_bytes.as_deref(),
                    inline_value.as_ref(),
                )?;
                if let Some(val) = parsed {
                    insert_pre_normalized_rows(
                        &self.deps,
                        pipeline,
                        ch,
                        &PreNormalizedInsertTarget {
                            telemetry_type,
                            target_table: table,
                            pillar,
                            signal,
                            project_id,
                        },
                        &val,
                    )
                    .await?;
                }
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

struct PreNormalizedInsertTarget<'a> {
    telemetry_type: &'a str,
    target_table: &'a str,
    pillar: TelemetryPillar,
    signal: BudgetSignal,
    project_id: &'a str,
}

impl TelemetryConsumer {
    /// Stores the batch of a job in which a Node.js server left what it had read of a request:
    /// whether the job was such a one.
    async fn store_accepted(
        &self,
        ch: &ClickHouseClient,
        pipeline: &TelemetryPipelineDeps,
        meta: &JobMetadata<'_>,
        input: &TelemetryPayloadInput<'_>,
    ) -> Result<bool, HandlerError> {
        let staged = input
            .plain_bytes
            .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
        let accepted = staged
            .as_ref()
            .or(input.inline_value)
            .and_then(|payload| accepted_from(meta.telemetry_type, payload));
        let Some((source, body)) = accepted else {
            return Ok(false);
        };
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
        ingest.store(batch, otlp).await.map_err(|err| {
            HandlerError::Failed(format!(
                "Telemetry ({}): the batch could not be stored: {err}",
                meta.telemetry_type
            ))
        })?;
        drain_job_wal(&self.deps, ch, &wal_writer, meta).await?;
        Ok(true)
    }

    async fn handle_otlp_or_rows(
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
        let (bytes_owned, is_protobuf, pre_normalized_json) = match (plain_bytes, inline_value) {
            (Some(bytes), _) => {
                let is_pb = detect_protobuf(data, bytes);
                let pre_norm = if is_pb {
                    None
                } else {
                    serde_json::from_slice::<Value>(bytes)
                        .ok()
                        .filter(is_pre_normalized_row_envelope)
                };
                (Some(bytes.to_vec()), is_pb, pre_norm)
            }
            (None, Some(val)) => {
                if is_pre_normalized_row_envelope(val) {
                    (None, false, Some(val.clone()))
                } else {
                    let encoded = serde_json::to_vec(val).map_err(|err| {
                        HandlerError::Failed(format!(
                            "Telemetry ({}): failed to serialize inline OTLP payload: {err}",
                            meta.telemetry_type
                        ))
                    })?;
                    (Some(encoded), false, None)
                }
            }
            (None, None) => return Ok(()),
        };

        if let Some(rows_envelope) = pre_normalized_json {
            let table = target_clickhouse_table(meta.telemetry_type).ok_or_else(|| {
                HandlerError::Failed(format!("Unknown telemetry type: {}", meta.telemetry_type))
            })?;
            let pillar = signal_to_pillar(signal);
            return insert_pre_normalized_rows(
                &self.deps,
                pipeline,
                ch,
                &PreNormalizedInsertTarget {
                    telemetry_type: meta.telemetry_type,
                    target_table: table,
                    pillar,
                    signal,
                    project_id: meta.project_id,
                },
                &rows_envelope,
            )
            .await;
        }

        let Some(payload_bytes) = bytes_owned else {
            return Ok(());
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
    if meta.project_id.trim().is_empty() {
        return Err(HandlerError::Failed(format!(
            "Telemetry ({}): missing projectId for OTLP payload",
            meta.telemetry_type
        )));
    }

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
        .ingest_decoded_signal(
            &authorized,
            signal,
            is_protobuf,
            plain_bytes,
            meta.service_name_header.as_deref(),
        )
        .await
    {
        if let IngestProcessError::Wal(ref wal_err) = err {
            if is_wal_storage_refusal(wal_err) {
                record_clickhouse_backpressure(deps).await;
            }
        }
        return Err(HandlerError::Failed(format!(
            "Telemetry ({}): OTLP ingest failed: {err}",
            meta.telemetry_type
        )));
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
        HandlerError::Failed(format!(
            "Telemetry ({}): failed to open ephemeral job WAL: {err}",
            meta.telemetry_type
        ))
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
        return Err(HandlerError::Failed(format!(
            "Telemetry ({}): ClickHouse drain failed: {err}",
            meta.telemetry_type
        )));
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

async fn insert_pre_normalized_rows(
    deps: &ExecutorDeps,
    pipeline: &TelemetryPipelineDeps,
    ch: &ClickHouseClient,
    target: &PreNormalizedInsertTarget<'_>,
    payload: &Value,
) -> Result<(), HandlerError> {
    let PreNormalizedInsertTarget {
        telemetry_type,
        target_table,
        pillar,
        signal,
        project_id,
    } = *target;
    let cfg = pipeline
        .pipeline_config
        .get_project_config(project_id, signal)
        .await;
    let retention_days = resolve_telemetry_retention_days(
        pillar,
        None,
        None,
        None,
        cfg.project_retention_config.as_ref(),
        (cfg.retention_days > 0).then_some(cfg.retention_days),
        cfg.max_retention_days,
    );

    let rows = extract_pre_normalized_rows(telemetry_type, project_id, payload, retention_days);
    if rows.is_empty() {
        return Ok(());
    }

    let mut ndjson = Vec::with_capacity(rows.len().saturating_mul(256));
    for row in rows {
        let line = serde_json::to_string(&Value::Object(row)).map_err(|err| {
            HandlerError::Failed(format!("Telemetry: failed to encode row: {err}"))
        })?;
        ndjson.extend_from_slice(line.as_bytes());
        ndjson.push(b'\n');
    }

    if let Err(err) = ch.insert_json_each_row_bytes(target_table, &ndjson).await {
        if is_storage_refusal(&err) {
            record_clickhouse_backpressure(deps).await;
        }
        return Err(HandlerError::Failed(format!(
            "Telemetry ({telemetry_type}): ClickHouse insert into {target_table} failed: {err}"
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
        "Syslog" | "syslog" | "SyslogStaged" | "syslog-staged" | "FluentLogs" | "fluentlogs"
        | "FluentLogsStaged" | "fluentlogs-staged" => Some(TelemetryKind::LogOrRows),
        "SecurityEvents"
        | "security-events"
        | "SecurityEventsStaged"
        | "security-events-staged" => Some(TelemetryKind::RowsOnly {
            table: "SecurityEventItemV1",
            pillar: TelemetryPillar::Logs,
            signal: BudgetSignal::SecurityEvents,
        }),
        "KubernetesCostIngest"
        | "kubernetes-cost-ingest"
        | "KubernetesCostIngestStaged"
        | "kubernetes-cost-ingest-staged" => Some(TelemetryKind::RowsOnly {
            table: "KubernetesCostAllocationV1",
            pillar: TelemetryPillar::Metrics,
            signal: BudgetSignal::Metrics,
        }),
        "ProductAnalyticsEvents" | "product-analytics-events" => Some(TelemetryKind::RowsOnly {
            table: "RumProductAnalyticsEventV1",
            pillar: TelemetryPillar::Logs,
            signal: BudgetSignal::Logs,
        }),
        _ => None,
    }
}

fn target_clickhouse_table(telemetry_type: &str) -> Option<&'static str> {
    match parse_telemetry_kind(telemetry_type)? {
        TelemetryKind::Otlp(BudgetSignal::Logs) | TelemetryKind::LogOrRows => Some("LogItemV3"),
        TelemetryKind::Otlp(BudgetSignal::Traces) => Some("SpanItemV3"),
        TelemetryKind::Otlp(BudgetSignal::Metrics) => Some("MetricItemV3"),
        TelemetryKind::Otlp(BudgetSignal::Profiles) => Some("ProfileItemV3"),
        TelemetryKind::Otlp(BudgetSignal::SecurityEvents) => Some("SecurityEventItemV1"),
        TelemetryKind::RowsOnly { table, .. } => Some(table),
    }
}

fn signal_to_pillar(signal: BudgetSignal) -> TelemetryPillar {
    match signal {
        BudgetSignal::Logs | BudgetSignal::SecurityEvents => TelemetryPillar::Logs,
        BudgetSignal::Traces => TelemetryPillar::Traces,
        BudgetSignal::Metrics => TelemetryPillar::Metrics,
        BudgetSignal::Profiles => TelemetryPillar::Profiles,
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
    JobMetadata {
        project_id,
        telemetry_type,
        ingestion_key_id,
        pinned_service_name,
        service_name_header,
        key_type,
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
            HandlerError::Failed(format!(
                "Telemetry: unsupported contentEncoding '{enc}': {err}"
            ))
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

fn is_pre_normalized_row_envelope(val: &Value) -> bool {
    if val.is_array() {
        return true;
    }
    let Some(obj) = val.as_object() else {
        return false;
    };
    let has_otlp_envelope = obj.contains_key("resourceLogs")
        || obj.contains_key("resourceSpans")
        || obj.contains_key("resourceMetrics")
        || obj.contains_key("resourceProfiles");
    if has_otlp_envelope {
        return false;
    }
    obj.get("rows").is_some_and(Value::is_array)
        || obj.get("events").is_some_and(Value::is_array)
        || obj.get("allocations").is_some_and(Value::is_array)
}

fn resolve_json_payload(
    telemetry_type: &str,
    plain_bytes: Option<&[u8]>,
    inline_value: Option<&Value>,
) -> Result<Option<Value>, HandlerError> {
    if let Some(bytes) = plain_bytes {
        let parsed = serde_json::from_slice::<Value>(bytes).map_err(|err| {
            HandlerError::Failed(format!(
                "Telemetry ({telemetry_type}): malformed staged JSON payload: {err}"
            ))
        })?;
        return Ok(Some(parsed));
    }
    Ok(inline_value.cloned())
}

fn inline_payload_for_type<'a>(telemetry_type: &str, data: &'a Value) -> Option<&'a Value> {
    match telemetry_type {
        "ProductAnalyticsEvents" | "product-analytics-events" => data
            .get("productAnalyticsEvents")
            .or_else(|| data.get("rows")),
        "KubernetesCostIngest" | "kubernetes-cost-ingest" => data
            .get("kubernetesCostIngest")
            .and_then(|v| v.get("costPayload").or(Some(v)))
            .or_else(|| data.get("rows")),
        _ => data
            .get("requestBody")
            .or_else(|| data.get("rows"))
            .or_else(|| data.get("body")),
    }
}

fn is_wal_storage_refusal(err: &WalWriterError) -> bool {
    match err {
        WalWriterError::Backpressure { .. } => true,
        WalWriterError::Storage(ch_err) => is_storage_refusal(ch_err),
        WalWriterError::Serialize(_) => false,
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
        let bytes: Option<Vec<u8>> =
            valkey.client().get(key).await.map_err(|err| {
                HandlerError::Failed(format!("Valkey read failed for {key}: {err}"))
            })?;
        return Ok(bytes);
    }
    let text = deps
        .cache
        .get(key)
        .await
        .map_err(|err| HandlerError::Failed(format!("Cache read failed for {key}: {err}")))?;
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

fn extract_pre_normalized_rows(
    telemetry_type: &str,
    default_project_id: &str,
    payload: &Value,
    retention_days: i64,
) -> Vec<Map<String, Value>> {
    let now = Utc::now();
    let ch_dt = now.format("%Y-%m-%d %H:%M:%S").to_string();
    let ch_dt64 = now.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
    let retention = format_retention_date(now, retention_days);
    let now_ns = u64::try_from(now.timestamp_nanos_opt().unwrap_or(0).max(0)).unwrap_or(0);

    let raw_rows: Option<&Vec<Value>> = payload
        .as_array()
        .or_else(|| payload.get("rows").and_then(Value::as_array))
        .or_else(|| payload.get("events").and_then(Value::as_array))
        .or_else(|| payload.get("allocations").and_then(Value::as_array));

    let Some(items) = raw_rows else {
        return Vec::new();
    };

    items
        .iter()
        .filter_map(Value::as_object)
        .map(|obj| {
            normalize_row(
                telemetry_type,
                default_project_id,
                obj,
                &ch_dt,
                &ch_dt64,
                &retention,
                now_ns,
            )
        })
        .collect()
}

fn normalize_row(
    telemetry_type: &str,
    default_project_id: &str,
    src: &Map<String, Value>,
    ch_dt: &str,
    ch_dt64: &str,
    retention: &str,
    now_ns: u64,
) -> Map<String, Value> {
    let mut row = src.clone();
    if !row.contains_key("projectId") && !default_project_id.is_empty() {
        row.insert("projectId".into(), Value::String(default_project_id.into()));
    }
    let is_product_analytics = matches!(
        telemetry_type,
        "ProductAnalyticsEvents" | "product-analytics-events"
    );
    if !is_product_analytics {
        if !row.contains_key("_id") {
            row.insert("_id".into(), Value::String(Uuid::new_v4().to_string()));
        }
        if !row.contains_key("createdAt") {
            row.insert("createdAt".into(), Value::String(ch_dt.to_string()));
        }
        if !row.contains_key("retentionDate") {
            row.insert("retentionDate".into(), Value::String(retention.to_string()));
        }
    }
    match parse_telemetry_kind(telemetry_type) {
        Some(TelemetryKind::Otlp(BudgetSignal::Logs) | TelemetryKind::LogOrRows) => {
            row.entry("primaryEntityId".to_string())
                .or_insert_with(|| Value::String(String::new()));
            row.entry("time".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("timeUnixNano".to_string())
                .or_insert_with(|| Value::from(now_ns));
            row.entry("severityText".to_string())
                .or_insert_with(|| Value::String("INFO".to_string()));
            row.entry("severityNumber".to_string())
                .or_insert_with(|| Value::from(9));
        }
        Some(TelemetryKind::Otlp(BudgetSignal::Traces)) => {
            row.entry("primaryEntityId".to_string())
                .or_insert_with(|| Value::String(String::new()));
            row.entry("startTime".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("endTime".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("startTimeUnixNano".to_string())
                .or_insert_with(|| Value::from(now_ns));
            row.entry("endTimeUnixNano".to_string())
                .or_insert_with(|| Value::from(now_ns));
            row.entry("durationUnixNano".to_string())
                .or_insert_with(|| Value::from(0));
        }
        Some(TelemetryKind::Otlp(BudgetSignal::Metrics)) => {
            row.entry("primaryEntityId".to_string())
                .or_insert_with(|| Value::String(String::new()));
            row.entry("name".to_string())
                .or_insert_with(|| Value::String("metric".to_string()));
            row.entry("time".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("timeUnixNano".to_string())
                .or_insert_with(|| Value::from(now_ns));
        }
        Some(TelemetryKind::Otlp(BudgetSignal::Profiles)) => {
            row.entry("primaryEntityId".to_string())
                .or_insert_with(|| Value::String(String::new()));
            row.entry("profileId".to_string())
                .or_insert_with(|| Value::String(Uuid::new_v4().to_string()));
            row.entry("startTime".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("endTime".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("startTimeUnixNano".to_string())
                .or_insert_with(|| Value::from(now_ns));
            row.entry("endTimeUnixNano".to_string())
                .or_insert_with(|| Value::from(now_ns));
            row.entry("durationNano".to_string())
                .or_insert_with(|| Value::from(0));
            row.entry("profileType".to_string())
                .or_insert_with(|| Value::String("cpu".to_string()));
            row.entry("unit".to_string())
                .or_insert_with(|| Value::String("nanoseconds".to_string()));
            row.entry("sampleCount".to_string())
                .or_insert_with(|| Value::from(0));
        }
        Some(TelemetryKind::RowsOnly {
            table: "SecurityEventItemV1",
            ..
        }) => {
            row.entry("primaryEntityId".to_string())
                .or_insert_with(|| Value::String(String::new()));
            row.entry("time".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("eventUid".to_string())
                .or_insert_with(|| Value::String(Uuid::new_v4().to_string()));
        }
        Some(TelemetryKind::RowsOnly {
            table: "KubernetesCostAllocationV1",
            ..
        }) => {
            row.entry("windowStart".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
            row.entry("windowEnd".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
        }
        Some(TelemetryKind::RowsOnly {
            table: "RumProductAnalyticsEventV1",
            ..
        }) => {
            row.entry("time".to_string())
                .or_insert_with(|| Value::String(ch_dt64.to_string()));
        }
        _ => {}
    }
    row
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
    fn telemetry_consumer_pure_helpers_cover_all_types_encodings_and_rows() {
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
        assert_eq!(
            parse_telemetry_kind("SyslogStaged"),
            Some(TelemetryKind::LogOrRows)
        );
        assert_eq!(
            parse_telemetry_kind("fluentlogs"),
            Some(TelemetryKind::LogOrRows)
        );
        assert!(matches!(
            parse_telemetry_kind("security-events-staged"),
            Some(TelemetryKind::RowsOnly {
                table: "SecurityEventItemV1",
                ..
            })
        ));
        assert!(matches!(
            parse_telemetry_kind("KubernetesCostIngest"),
            Some(TelemetryKind::RowsOnly {
                table: "KubernetesCostAllocationV1",
                ..
            })
        ));
        assert!(matches!(
            parse_telemetry_kind("ProductAnalyticsEvents"),
            Some(TelemetryKind::RowsOnly {
                table: "RumProductAnalyticsEventV1",
                ..
            })
        ));
        assert_eq!(parse_telemetry_kind("UnknownKind"), None);

        assert_eq!(target_clickhouse_table("Logs"), Some("LogItemV3"));
        assert_eq!(target_clickhouse_table("Traces"), Some("SpanItemV3"));
        assert_eq!(target_clickhouse_table("Metrics"), Some("MetricItemV3"));
        assert_eq!(target_clickhouse_table("Profiles"), Some("ProfileItemV3"));
        assert_eq!(
            target_clickhouse_table("SecurityEvents"),
            Some("SecurityEventItemV1")
        );
        assert_eq!(target_clickhouse_table("Nope"), None);

        assert_eq!(signal_to_pillar(BudgetSignal::Logs), TelemetryPillar::Logs);
        assert_eq!(
            signal_to_pillar(BudgetSignal::SecurityEvents),
            TelemetryPillar::Logs
        );
        assert_eq!(
            signal_to_pillar(BudgetSignal::Traces),
            TelemetryPillar::Traces
        );
        assert_eq!(
            signal_to_pillar(BudgetSignal::Metrics),
            TelemetryPillar::Metrics
        );
        assert_eq!(
            signal_to_pillar(BudgetSignal::Profiles),
            TelemetryPillar::Profiles
        );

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

        assert!(is_pre_normalized_row_envelope(&json!([{"body": "hi"}])));
        assert!(is_pre_normalized_row_envelope(&json!({ "rows": [] })));
        assert!(is_pre_normalized_row_envelope(&json!({ "events": [] })));
        assert!(is_pre_normalized_row_envelope(
            &json!({ "allocations": [] })
        ));
        assert!(!is_pre_normalized_row_envelope(
            &json!({ "resourceLogs": [], "rows": [] })
        ));
        assert!(!is_pre_normalized_row_envelope(&json!("str")));

        assert!(inline_payload_for_type(
            "ProductAnalyticsEvents",
            &json!({ "productAnalyticsEvents": [] })
        )
        .is_some());
        assert!(inline_payload_for_type(
            "KubernetesCostIngest",
            &json!({ "kubernetesCostIngest": { "costPayload": { "allocations": [] } } })
        )
        .is_some());
        assert!(inline_payload_for_type("Logs", &json!({ "requestBody": {} })).is_some());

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

        // Exercise normalize_row across all 7 target tables.
        for ty in [
            "Logs",
            "Traces",
            "Metrics",
            "Profiles",
            "SecurityEvents",
            "KubernetesCostIngest",
            "ProductAnalyticsEvents",
        ] {
            let rows = extract_pre_normalized_rows(ty, "proj-1", &json!([{ "extra": 1 }]), 15);
            assert_eq!(rows.len(), 1, "type={ty}");
            assert_eq!(rows[0].get("projectId"), Some(&json!("proj-1")));
        }
        assert!(extract_pre_normalized_rows("Logs", "proj-1", &json!({}), 15).is_empty());
        assert!(resolve_json_payload("Logs", Some(b"not-json"), None).is_err());
    }

    #[tokio::test]
    async fn live_pg_ch_valkey_telemetry_consumer_handles_staged_otlp_pre_normalized_and_backpressure(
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
        // Unknown type -> error.
        assert!(consumer_no_ch
            .run(WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({ "type": "TotallyUnknown" }),
                JobDeadline::none(),
            ))
            .await
            .is_err());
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

        // Pre-normalized Syslog rows & SecurityEvents & ProductAnalyticsEvents & empty body.
        consumer
            .run(WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({
                    "type": "Syslog",
                    "projectId": project_id.to_string(),
                    "rows": [{ "body": "syslog line 1", "attributes": {} }]
                }),
                JobDeadline::none(),
            ))
            .await?;
        consumer
            .run(WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({
                    "type": "ProductAnalyticsEvents",
                    "projectId": project_id.to_string(),
                    "productAnalyticsEvents": [{
                        "rumApplicationId": Uuid::new_v4().to_string(),
                        "eventName": "$pageview",
                        "visitorId": "v-1",
                        "sessionId": "s-1"
                    }]
                }),
                JobDeadline::none(),
            ))
            .await?;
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
            .set(
                &kept_key,
                json!([{ "body": "retry me" }]).to_string(),
                Duration::from_secs(60),
            )
            .await?;
        let consumer_bad_ch = TelemetryConsumer::new(deps_bad_ch.clone());
        assert!(consumer_bad_ch
            .run(WorkerJobContext::new(
                TELEMETRY_HANDLER_NAME,
                QueueName::Telemetry,
                json!({
                    "type": "SyslogStaged",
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
}
