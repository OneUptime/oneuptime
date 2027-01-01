//! One read of an Azure connection's event hubs (Node's `CloudStreamReader.ts` and
//! `AzureEventHubsIngestService.ts`, #14928).
//!
//! `CloudStream:ReadDueEventHubs` queues one every minute for every Azure connection that is on
//! and streams, unless the last one still waits or runs; `CloudStream:ReadEventHubs` runs it.
//! Should two reads of a connection be at it all the same - a server that stood still, or one of
//! the release before - a lease in PostgreSQL keeps them apart, over all servers: a read that
//! does not get it reads nothing, and one that lost it stores nothing more. A read:
//!
//! 1. holds to the project as every ingest path does - a plan with telemetry, a project not
//!    blocked, one that may be billed - else it reads nothing, says why on the connection, and
//!    Event Hubs keeps the events for when it may;
//! 2. finds the connection's namespaces, kept five minutes once there are some;
//! 3. reads each from where the last read stopped - Postgres's `streamState`, or the newer
//!    offsets the server's cache holds of a read that stopped before it wrote them - within
//!    [`CLOUD_STREAM_EVENT_HUB_MAX_BYTES_PER_READ`] and [`CLOUD_STREAM_READ_DEADLINE`]: each
//!    gets its share, and those the last read had no time for come first. When some hold more,
//!    the next read follows at once ([`CloudStreamReadOutcome::read_on_after`]);
//! 4. decodes each fetch's events against the connection's telemetry service, its resources as
//!    its reads wrote them and the metric definitions its reads keep, hands them to the
//!    telemetry ingest - drop filters, scrub rules, pipelines, retention and billing apply as
//!    to any other telemetry - and only once they are taken moves the partition's offset: in
//!    the server's cache at once, so a read that stops half way never ingests an event twice,
//!    and in Postgres when it is done;
//! 5. notes on the connection what came from where, that it read, or why it could not, and which
//!    regions are behind or let go of events before they were read. The project's owners are
//!    emailed about both, `behind` says when.
//!
//! The project is the connection's: nothing an event says changes where it is written. A read
//! never fails its job: a failure is said on the connection and logged.

use super::azure::{
    read_azure_cloud_stream_state, AzureCloudStreamState, StreamOffsets,
    AZURE_CLOUD_STREAM_MAX_PARTITIONS, CLOUD_STREAM_EVENT_HUB_MAX_BYTES_PER_READ,
};
use super::behind::{is_lost_soon, tell_owners, AboutConnection, LostSoon, Standing};
use super::diagnostic_records::{
    decode_azure_diagnostic_events, AzureStreamContext, AzureStreamMetricDefinition,
    AzureStreamResource, DeliveredResource, StreamSighting,
};
use super::event_hubs::{
    describe_cloud_error, EventHubBatch, EventHubNamespace, EventHubsDelivery, EventHubsProblem,
    EventHubsRead, EventHubsStream, KafkaConnector,
};
use super::stream_summary::{note_delivery, note_read, note_refusal, note_standing};
use crate::cloud_reads::streamed::OwnReads;
use crate::cloud_savings::cloud::ConnectionSettings;
use crate::cloud_savings::clouds::Clouds;
use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use ou_cache::CacheBackend;
use ou_notifications::email_service::MailService;
use ou_runtime::app_metrics::telemetry_ingest::{self, IngestRoute};
use ou_telemetry::cloud_connection_service::ensure_cloud_connection_service;
use ou_telemetry::cloud_stream_summary::CloudStreamSummary;
use ou_workers::execution::{
    take_lease, CronLeaseError, CronLockConfig, CronLockGuard, DeadlineReason, JobDeadline,
    PgCronLeaseStore,
};
use ou_workers::TelemetryImporter;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

/// How long a read may read.
pub const CLOUD_STREAM_READ_DEADLINE: Duration = Duration::from_secs(45);
/// How long a connection's namespaces are kept once there are some.
const NAMESPACES_TTL: Duration = Duration::from_secs(5 * 60);
/// How long a connection's resources are kept.
const RESOURCES_TTL: Duration = Duration::from_secs(10 * 60);
/// How long it is kept for how long an event hub keeps its events.
const RETENTION_TTL: Duration = Duration::from_secs(60 * 60);
/// How long an event hub keeps its events unless it is told otherwise, the least there is.
const SHORTEST_RETENTION: Duration = Duration::from_secs(60 * 60);
/// The most connections whose namespaces and resources are kept.
const MAX_CACHED_CONNECTIONS: usize = 1000;
/// How many of a connection's archived resources events are linked to, the last archived first;
/// its live ones all are.
const MAX_RESOURCES: i64 = 10_000;
/// Where the server's cache keeps the offsets a read reached before it wrote them.
pub const REACHED_OFFSETS_NAMESPACE: &str = "cloudstream:eventhub";
const CACHED_OFFSET_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Datapoints in one ingest at most (`MAX_DATAPOINTS_PER_JOB`).
pub const MAX_DATAPOINTS_PER_JOB: usize = 10_000;
/// Log records in one ingest at most (`MAX_LOG_RECORDS_PER_JOB`).
pub const MAX_LOG_RECORDS_PER_JOB: usize = 5_000;
/// The largest offset JSON keeps exactly.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// How a read went (`CloudStreamReadOutcome.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamReadStatus {
    /// Nothing was read: the connection does not stream, or the project may not take telemetry.
    Skipped,
    /// The event hubs were read.
    Read,
    /// They could not be.
    Failed,
}

impl StreamReadStatus {
    /// As Node words it: `skipped`, `read`, `failed`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Skipped => "skipped",
            Self::Read => "read",
            Self::Failed => "failed",
        }
    }
}

/// What a read did (`CloudStreamReadOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudStreamReadOutcome {
    /// How it went.
    pub status: StreamReadStatus,
    /// The events ingested.
    pub events: usize,
    /// Why it skipped or failed, in a word or two.
    pub reason: Option<&'static str>,
    /// The event hubs hold more than this read took: how long until the next one can go on.
    pub read_on_after: Option<Duration>,
}

impl CloudStreamReadOutcome {
    fn of(status: StreamReadStatus, events: usize, reason: Option<&'static str>) -> Self {
        Self {
            status,
            events,
            reason,
            read_on_after: None,
        }
    }
}

/// Whether a project may take telemetry now (`isAdmitted`): a plan with telemetry, not
/// blocked, and one pay-as-you-go billing takes.
#[async_trait]
pub trait StreamAdmission: Send + Sync {
    /// `true` when the project may; an error when that could not be told.
    async fn is_admitted(&self, project_id: Uuid) -> Result<bool, String>;
}

/// What a read reads and writes with.
pub struct StreamReadDeps<'a> {
    /// The database.
    pub pool: &'a PgPool,
    /// Microsoft Entra ID and Resource Manager.
    pub clouds: &'a Clouds,
    /// What opens the stream to a namespace.
    pub connector: &'a dyn KafkaConnector,
    /// The telemetry ingest.
    pub importer: &'a dyn TelemetryImporter,
    /// The admission every ingest path holds to.
    pub admission: &'a dyn StreamAdmission,
    /// The server's cache.
    pub cache: &'a dyn CacheBackend,
    /// What the project's owners are emailed with; none of them are without it.
    pub mail: Option<&'a MailService>,
    /// The key a connection's secrets are encrypted with.
    pub encryption_secret: &'a str,
    /// The one before it, while secrets are moved to the new one.
    pub previous_encryption_secret: Option<&'a str>,
}

impl std::fmt::Debug for StreamReadDeps<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamReadDeps").finish_non_exhaustive()
    }
}

/// What this process keeps of a connection, with when it was read.
pub(super) type Kept<T> = Mutex<HashMap<String, (Instant, T)>>;

static NAMESPACES: LazyLock<Kept<Vec<EventHubNamespace>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static RESOURCES: LazyLock<Kept<HashMap<String, AzureStreamResource>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static RETENTIONS: LazyLock<Kept<Duration>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// By namespace, the partitions that were read in the round the last read ended in: the next read
/// goes on with the others.
pub(super) static ROUNDS: LazyLock<Kept<Vec<i32>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn kept<T: Clone>(store: &Kept<T>, key: &str, ttl: Duration) -> Option<T> {
    store
        .lock()
        .get(key)
        .filter(|(at, _)| at.elapsed() < ttl)
        .map(|(_, value)| value.clone())
}

pub(super) fn keep<T>(store: &Kept<T>, key: &str, value: T) {
    let mut store = store.lock();
    while store.len() >= MAX_CACHED_CONNECTIONS && !store.contains_key(key) {
        let oldest = store
            .iter()
            .min_by_key(|(_, (at, _))| *at)
            .map(|(key, _)| key.clone());
        match oldest {
            Some(oldest) => store.remove(&oldest),
            None => break,
        };
    }
    store.insert(key.to_string(), (Instant::now(), value));
}

/// Forgets what this process keeps (tests).
#[cfg(any(test, feature = "testkit"))]
pub fn reset() {
    NAMESPACES.lock().clear();
    RESOURCES.lock().clear();
    RETENTIONS.lock().clear();
    ROUNDS.lock().clear();
}

/// The key metrics each resource type is read with, from what the connection's reads keep
/// (`pullState.azureMetricDefinitions`, `readDefinitions`).
pub fn read_definitions(
    pull_state: Option<&Value>,
) -> HashMap<String, HashMap<String, AzureStreamMetricDefinition>> {
    let mut definitions = HashMap::new();
    let Some(cache) = pull_state
        .and_then(|state| state.get("azureMetricDefinitions"))
        .and_then(Value::as_object)
    else {
        return definitions;
    };
    let text = |value: Option<&Value>| match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(true)) => "true".to_string(),
        _ => String::new(),
    };
    for (resource_type, entry) in cache.iter().take(500) {
        let Some(metrics) = entry.get("metrics").and_then(Value::as_array) else {
            continue;
        };
        let mut by_name = HashMap::new();
        for metric in metrics.iter().take(50) {
            let name = text(metric.get("name"));
            let aggregation = text(metric.get("aggregation"));
            if name.is_empty() || aggregation.is_empty() {
                continue;
            }
            by_name.insert(
                name.to_lowercase(),
                AzureStreamMetricDefinition {
                    name,
                    aggregation,
                    unit: text(metric.get("unit")),
                    grain: text(metric.get("grain")).to_uppercase(),
                },
            );
        }
        definitions.insert(resource_type.to_lowercase(), by_name);
    }
    definitions
}

/// The connection's resources, as its reads wrote them: what an event names is linked to it.
/// Archived ones too: one that was only silent is named again when it speaks.
async fn resources_of(
    pool: &PgPool,
    connection_id: Uuid,
) -> Result<HashMap<String, AzureStreamResource>, sqlx::Error> {
    let key = connection_id.to_string();
    if let Some(resources) = kept(&RESOURCES, &key, RESOURCES_TTL) {
        return Ok(resources);
    }
    let rows = sqlx::query(
        r#"SELECT COALESCE("name", '') AS "name",
                  COALESCE("providerResourceId", '') AS "providerResourceId",
                  COALESCE("telemetryAttributes"->>'azuremonitor.resource_id', '') AS "monitorId",
                  COALESCE("cloudRegion", '') AS "cloudRegion",
                  COALESCE("cloudResourceType", '') AS "cloudResourceType",
                  COALESCE("cloudResourceGroup", '') AS "cloudResourceGroup",
                  COALESCE("cloudAccountId", '') AS "cloudAccountId"
           FROM "CloudResource"
           WHERE "cloudConnectionId" = $1 AND "cloudProvider" = 'azure' AND "deletedAt" IS NULL
             AND ("isArchived" = FALSE OR "_id" IN (
                 SELECT "_id" FROM "CloudResource"
                 WHERE "cloudConnectionId" = $1 AND "cloudProvider" = 'azure'
                   AND "deletedAt" IS NULL AND "isArchived" = TRUE
                 ORDER BY "archivedAt" DESC NULLS LAST
                 LIMIT $2))"#,
    )
    .bind(connection_id)
    .bind(MAX_RESOURCES)
    .fetch_all(pool)
    .await?;
    let mut resources = HashMap::new();
    for row in rows {
        let provider_resource_id: String = row.try_get("providerResourceId")?;
        let monitor_id: String = row.try_get("monitorId")?;
        let resource_id = if monitor_id.is_empty() {
            provider_resource_id.clone()
        } else {
            monitor_id
        };
        if resource_id.is_empty() {
            continue;
        }
        resources.insert(
            resource_id.to_lowercase(),
            AzureStreamResource {
                provider_resource_id: if provider_resource_id.is_empty() {
                    resource_id.clone()
                } else {
                    provider_resource_id
                },
                resource_id,
                name: row.try_get("name")?,
                resource_type: row.try_get("cloudResourceType")?,
                resource_group: row.try_get("cloudResourceGroup")?,
                region: row.try_get::<String, _>("cloudRegion")?.to_lowercase(),
                subscription_id: row.try_get::<String, _>("cloudAccountId")?.to_lowercase(),
            },
        );
    }
    keep(&RESOURCES, &key, resources.clone());
    Ok(resources)
}

fn cached_offset_key(connection_id: Uuid, namespace: &str, partition: i32) -> String {
    format!("{REACHED_OFFSETS_NAMESPACE}:{connection_id}:{namespace}:{partition}")
}

/// The offsets to read from: Postgres's, or the cache's where a read moved them on and stopped
/// before it wrote them to Postgres (`withRedisOffsets`).
async fn with_cached_offsets(
    cache: &dyn CacheBackend,
    connection_id: Uuid,
    namespaces: &[EventHubNamespace],
    stored: &StreamOffsets,
) -> StreamOffsets {
    let mut offsets: StreamOffsets = namespaces
        .iter()
        .map(|namespace| {
            (
                namespace.name.clone(),
                stored.get(&namespace.name).cloned().unwrap_or_default(),
            )
        })
        .collect();
    for namespace in namespaces {
        let keys: Vec<String> = (0..AZURE_CLOUD_STREAM_MAX_PARTITIONS)
            .map(|partition| cached_offset_key(connection_id, &namespace.name, partition))
            .collect();
        let values = futures::future::join_all(keys.iter().map(|key| cache.get(key))).await;
        let known = offsets.entry(namespace.name.clone()).or_default();
        for (partition, value) in (0..AZURE_CLOUD_STREAM_MAX_PARTITIONS).zip(values) {
            let Ok(value) = value else {
                return offsets;
            };
            let Some(offset) = value
                .and_then(|value| value.trim().parse::<i64>().ok())
                .filter(|offset| (0..=MAX_SAFE_INTEGER).contains(offset))
            else {
                continue;
            };
            if known.get(&partition).is_none_or(|stored| offset > *stored) {
                known.insert(partition, offset);
            }
        }
    }
    offsets
}

/// Resources as they go to the ingest: each chunk at most `limit` datapoints or records, a
/// resource never split (`AwsFirehoseIngestService.chunk`).
fn chunk(resources: Vec<DeliveredResource>, limit: usize) -> Vec<Vec<Value>> {
    let mut chunks = Vec::new();
    let mut current: Vec<Value> = Vec::new();
    let mut count = 0;
    for delivered in resources {
        if !current.is_empty() && count + delivered.count > limit {
            chunks.push(std::mem::take(&mut current));
            count = 0;
        }
        current.push(delivered.resource);
        count += delivered.count;
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// Each fetch's events, decoded and ingested; each partition's offset kept in the server's cache
/// once its events are (`AzureEventHubsIngestService.deliver` and the reader's `onOffset`).
struct Delivery<'a> {
    deps: &'a StreamReadDeps<'a>,
    project_id: Uuid,
    connection_id: Uuid,
    context: AzureStreamContext,
    sightings: Mutex<Vec<StreamSighting>>,
    /// Region -> the events its event hub let go of before they were read.
    lost: Mutex<BTreeMap<String, i64>>,
}

impl Delivery<'_> {
    /// Hands a batch's events to the ingest.
    async fn ingest(&self, batch: &EventHubBatch<'_>) -> Result<(), String> {
        let decoded = decode_azure_diagnostic_events(
            &batch.records,
            &self.context,
            &batch.namespace.region,
            Utc::now().timestamp_millis(),
        );
        let source = self.connection_id.to_string();
        // The resources move into what is handed on: `json!` would copy them.
        for resources in chunk(decoded.resource_metrics, MAX_DATAPOINTS_PER_JOB) {
            let metrics = Value::from_iter([("resourceMetrics", resources)]);
            self.deps
                .importer
                .import_metrics(self.project_id, &source, &metrics)
                .await?;
        }
        for resources in chunk(decoded.resource_logs, MAX_LOG_RECORDS_PER_JOB) {
            let logs = Value::from_iter([("resourceLogs", resources)]);
            self.deps
                .importer
                .import_logs(self.project_id, &source, &logs)
                .await?;
        }
        self.sightings.lock().extend(decoded.sightings);
        Ok(())
    }
}

#[async_trait]
impl EventHubsDelivery for Delivery<'_> {
    /// Counted as one request taken in, as what AWS and Google Cloud deliver is.
    async fn deliver(&self, batch: EventHubBatch<'_>) -> Result<(), String> {
        let began = Instant::now();
        let ingested = self.ingest(&batch).await;
        let values = batch
            .records
            .iter()
            .filter_map(|record| record.value.as_ref());
        telemetry_ingest::record_request(
            IngestRoute::new("logs", "azure-event-hubs"),
            if ingested.is_ok() {
                "accepted"
            } else {
                "error"
            },
            began.elapsed().as_secs_f64() * 1000.0,
            values.map(|value| value.len() as u64).sum(),
        );
        ingested
    }

    async fn on_offset(&self, namespace: &str, partition: i32, offset: i64) {
        // Postgres has them at the end of the read.
        let key = cached_offset_key(self.connection_id, namespace, partition);
        let kept = self
            .deps
            .cache
            .set(&key, offset.to_string(), CACHED_OFFSET_TTL);
        let _ = kept.await;
    }

    async fn on_lost(
        &self,
        namespace: &EventHubNamespace,
        partition: i32,
        events: i64,
        first: i64,
    ) {
        *self
            .lost
            .lock()
            .entry(namespace.region.clone())
            .or_default() += events;
        // Kept at once, so the next read does not count the same events again.
        self.on_offset(&namespace.name, partition, first).await;
    }

    fn on_skipped(&self, namespace: &str, batches: u32, first: &str) {
        tracing::warn!(
            connection_id = %self.connection_id,
            "Cloud stream: batches of events in {namespace} could not be read and were passed over: {batches}. {first}"
        );
    }
}

/// The offsets reached and what the next read begins with, kept with the event hubs'
/// subscription - unless streaming was stopped while the read ran (`writeOffsets`).
async fn write_state(
    pool: &PgPool,
    connection_id: Uuid,
    state: &AzureCloudStreamState,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "CloudConnection" SET "streamState" = $2
           WHERE "_id" = $1 AND "streamKeyCreatedAt" IS NOT NULL AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .bind(state.to_json())
    .execute(pool)
    .await?;
    Ok(())
}

/// Keeps two reads of a connection apart, whatever servers they run on: a lease in the database,
/// renewed while the read goes on.
struct ReadLock {
    lease: CronLockGuard,
    /// Ends as the read does, also one that is cut off: the lease is given back then.
    read: JobDeadline,
}

impl ReadLock {
    /// `None` while another read of the connection has it.
    async fn take(pool: &PgPool, connection_id: Uuid) -> Result<Option<Self>, CronLeaseError> {
        let read = JobDeadline::none();
        let lease = take_lease(
            Arc::new(PgCronLeaseStore::new(pool.clone())),
            &format!("CloudStream:ReadEventHubs:{connection_id}"),
            &Uuid::new_v4().to_string(),
            read.clone(),
            CronLockConfig {
                grace_duration: Duration::ZERO,
                ..CronLockConfig::default()
            },
        )
        .await?;
        Ok(lease.map(|lease| Self { lease, read }))
    }
}

impl Drop for ReadLock {
    fn drop(&mut self) {
        let over = "The read of the event hubs is over.".to_string();
        self.read.end(DeadlineReason::Timeout(over));
    }
}

/// The delivery of the read that holds the connection's lock.
struct LockedDelivery<'a> {
    lock: &'a ReadLock,
    delivery: &'a Delivery<'a>,
    /// Where this read got to: the partitions it moved on in.
    reached: Mutex<StreamOffsets>,
}

#[async_trait]
impl EventHubsDelivery for LockedDelivery<'_> {
    async fn deliver(&self, batch: EventHubBatch<'_>) -> Result<(), String> {
        // Another read of the connection takes the same events once this one's lease is gone.
        if !self.lock.lease.is_still_held().await.map_err(said)? {
            return Err("another read of the connection may have started".to_string());
        }
        self.delivery.deliver(batch).await
    }

    async fn on_offset(&self, namespace: &str, partition: i32, offset: i64) {
        self.reached
            .lock()
            .entry(namespace.to_string())
            .or_default()
            .insert(partition, offset);
        self.delivery.on_offset(namespace, partition, offset).await;
    }

    async fn on_lost(
        &self,
        namespace: &EventHubNamespace,
        partition: i32,
        events: i64,
        first: i64,
    ) {
        self.reached
            .lock()
            .entry(namespace.name.clone())
            .or_default()
            .insert(partition, first);
        let counted = self.delivery.on_lost(namespace, partition, events, first);
        counted.await;
    }

    fn on_skipped(&self, namespace: &str, batches: u32, first: &str) {
        self.delivery.on_skipped(namespace, batches, first);
    }
}

/// The namespaces in the order they are read: those the last read had no time for first.
fn in_turn(namespaces: &[EventHubNamespace], read_first: &[String]) -> Vec<EventHubNamespace> {
    let mut in_turn = namespaces.to_vec();
    in_turn.sort_by_key(|namespace| {
        let waited = read_first.iter().position(|name| *name == namespace.name);
        waited.unwrap_or(read_first.len())
    });
    in_turn
}

/// A read of a connection's event hubs that got to them.
struct Reading<'a> {
    deps: &'a StreamReadDeps<'a>,
    stream: &'a EventHubsStream<'a>,
    connection: AboutConnection<'a>,
    host_subscription_id: &'a str,
    namespaces: &'a [EventHubNamespace],
}

impl Reading<'_> {
    /// How long a namespace's event hub keeps its events: the shortest there is when Azure does
    /// not say.
    async fn retention_of(&self, namespace: &str) -> Duration {
        if let Some(retention) = kept(&RETENTIONS, namespace, RETENTION_TTL) {
            return retention;
        }
        let connection_id = self.connection.id.to_string();
        let asked = self
            .stream
            .retention(&connection_id, self.host_subscription_id, namespace);
        match asked.await {
            Ok(Some(retention)) => {
                keep(&RETENTIONS, namespace, retention);
                retention
            }
            Ok(None) => SHORTEST_RETENTION,
            Err(error) => {
                tracing::debug!(
                    %connection_id,
                    "Cloud stream: Azure did not say how long an event hub keeps its events: {}",
                    error.message
                );
                SHORTEST_RETENTION
            }
        }
    }

    /// The event hubs that let go of events soon which were not read yet.
    async fn lost_soon(&self, standing: &Standing, now: DateTime<Utc>) -> Vec<LostSoon> {
        let mut hubs = Vec::new();
        for hub in &standing.behind {
            let mut namespaces = self.namespaces.iter();
            let namespace = namespaces.find(|namespace| namespace.region == hub.region);
            let since = DateTime::parse_from_rfc3339(&hub.since).map(|since| since.to_utc());
            let (Some(namespace), Ok(since)) = (namespace, since) else {
                continue;
            };
            let long = |kept_for: Duration| TimeDelta::from_std(kept_for).unwrap_or(TimeDelta::MAX);
            if !is_lost_soon(since, long(SHORTEST_RETENTION), now) {
                continue;
            }
            let kept_for = long(self.retention_of(&namespace.name).await);
            if is_lost_soon(since, kept_for, now) {
                hubs.push(LostSoon {
                    region: hub.region.clone(),
                    since,
                    kept_for,
                });
            }
        }
        hubs
    }

    /// Says on the connection how far behind its event hubs are after `read` and what they let go
    /// of unread, and tells the project's owners.
    async fn say_standing(
        &self,
        before: &CloudStreamSummary,
        read: &EventHubsRead,
        lost: &BTreeMap<String, i64>,
        now: DateTime<Utc>,
    ) {
        let connection_id = self.connection.id;
        for (region, events) in lost {
            tracing::warn!(
                %connection_id,
                "Cloud stream: the event hub in {region} let go of {events} events before they were read"
            );
        }
        let standing = Standing::after(before, self.namespaces, read, lost, now);
        if standing.is_news(before) {
            note_standing(self.deps.pool, connection_id, &standing, now).await;
        }
        let Some(mail) = self.deps.mail else {
            return;
        };
        let lost_soon = self.lost_soon(&standing, now).await;
        let told = tell_owners(
            self.deps.pool,
            mail,
            &self.connection,
            lost,
            &lost_soon,
            now,
        );
        if let Err(error) = told.await {
            tracing::warn!(
                %connection_id,
                "Cloud stream: the project's owners could not be told how its event hubs are read: {error}"
            );
        }
    }
}

/// One read of a connection's event hubs (`readAzure`); none while another one goes on.
pub async fn read_azure(
    deps: &StreamReadDeps<'_>,
    connection_id: Uuid,
    now: DateTime<Utc>,
) -> CloudStreamReadOutcome {
    let lock = match ReadLock::take(deps.pool, connection_id).await {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            return CloudStreamReadOutcome::of(
                StreamReadStatus::Skipped,
                0,
                Some("another read goes on"),
            )
        }
        Err(error) => {
            tracing::warn!(
                %connection_id,
                "Cloud stream: its event hubs are left for the next minute, as the lock that keeps two reads of them apart could not be taken: {error}"
            );
            return CloudStreamReadOutcome::of(StreamReadStatus::Failed, 0, Some("error"));
        }
    };
    let outcome = match try_read_azure(deps, &lock, connection_id, now).await {
        Ok(outcome) => outcome,
        Err(Failure::Overtaken) => {
            tracing::warn!(
                %connection_id,
                "Cloud stream: a read of its event hubs went on for too long and was stopped: another one may have started since, and reads the rest."
            );
            CloudStreamReadOutcome::of(StreamReadStatus::Failed, 0, Some("overtaken"))
        }
        Err(Failure::Delivery(message)) => {
            // The ingest could not take what was read: OneUptime's trouble, not the
            // connection's. Nothing is said on it; what the cache holds of the fetches
            // that were taken stays, and the rest is read again.
            tracing::warn!(
                %connection_id,
                "Cloud stream: events read from its event hubs could not be ingested; they are read again next minute. {message}"
            );
            CloudStreamReadOutcome::of(StreamReadStatus::Failed, 0, Some("queue"))
        }
        Err(Failure::Other(message, problem)) => {
            tracing::warn!(%connection_id, "Cloud stream: its event hubs could not be read: {message}");
            note_refusal(deps.pool, connection_id, problem.as_str(), now).await;
            CloudStreamReadOutcome::of(StreamReadStatus::Failed, 0, Some("error"))
        }
    };
    lock.lease.release().await;
    outcome
}

enum Failure {
    /// The read's lease is gone, so another read may have started.
    Overtaken,
    Delivery(String),
    Other(String, EventHubsProblem),
}

fn said(error: CronLeaseError) -> String {
    error.to_string()
}

fn store_failure(error: sqlx::Error) -> Failure {
    Failure::Other(error.to_string(), EventHubsProblem::Unreachable)
}

async fn try_read_azure(
    deps: &StreamReadDeps<'_>,
    lock: &ReadLock,
    connection_id: Uuid,
    now: DateTime<Utc>,
) -> Result<CloudStreamReadOutcome, Failure> {
    let started = Instant::now();
    let row = sqlx::query(
        r#"SELECT "projectId", "name", "provider", "isEnabled", "config",
                  "secrets"::text AS "secretsText", "streamState", "streamSummary", "pullState",
                  "streamKeyCreatedAt" IS NOT NULL AS "isStreaming"
           FROM "CloudConnection" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .fetch_optional(deps.pool)
    .await
    .map_err(store_failure)?;
    let Some(row) = row else {
        return Ok(CloudStreamReadOutcome::of(
            StreamReadStatus::Skipped,
            0,
            Some("not streaming"),
        ));
    };
    let project_id: Option<Uuid> = row.try_get("projectId").map_err(store_failure)?;
    let provider: String = row.try_get("provider").map_err(store_failure)?;
    let is_enabled: Option<bool> = row.try_get("isEnabled").map_err(store_failure)?;
    let is_streaming: bool = row.try_get("isStreaming").map_err(store_failure)?;
    let Some(project_id) = project_id.filter(|_| {
        provider.eq_ignore_ascii_case("azure") && is_enabled != Some(false) && is_streaming
    }) else {
        return Ok(CloudStreamReadOutcome::of(
            StreamReadStatus::Skipped,
            0,
            Some("not streaming"),
        ));
    };
    let stream_state: Option<Value> = row.try_get("streamState").map_err(store_failure)?;
    let Some(state) = read_azure_cloud_stream_state(stream_state.as_ref()) else {
        return Ok(CloudStreamReadOutcome::of(
            StreamReadStatus::Skipped,
            0,
            Some("no event hubs' subscription"),
        ));
    };
    let admitted = deps
        .admission
        .is_admitted(project_id)
        .await
        .map_err(Failure::Delivery)?;
    if !admitted {
        note_refusal(deps.pool, connection_id, "not-allowed", now).await;
        return Ok(CloudStreamReadOutcome::of(
            StreamReadStatus::Skipped,
            0,
            Some("project may not take telemetry"),
        ));
    }
    let config: Option<Value> = row.try_get("config").map_err(store_failure)?;
    let secrets_text: Option<String> = row.try_get("secretsText").map_err(store_failure)?;
    let settings = ConnectionSettings::from_row(
        project_id,
        connection_id,
        &provider,
        config.as_ref(),
        secrets_text.as_deref().unwrap_or(""),
        deps.encryption_secret,
        deps.previous_encryption_secret,
    )
    .map_err(|error| {
        let problem = describe_cloud_error(&error);
        Failure::Other(error.message, problem)
    })?;
    let us_government = settings.is_azure_government().map_err(|error| {
        let problem = describe_cloud_error(&error);
        Failure::Other(error.message, problem)
    })?;
    let stream = EventHubsStream {
        clouds: deps.clouds,
        settings: &settings,
        us_government,
        connector: deps.connector,
    };

    // Kept by subscription too: streaming started again elsewhere is looked for afresh.
    let namespaces_key = format!("{connection_id}|{}", state.host_subscription_id);
    let namespaces = match kept(&NAMESPACES, &namespaces_key, NAMESPACES_TTL) {
        Some(namespaces) => namespaces,
        None => {
            let namespaces = stream
                .list_namespaces(&connection_id.to_string(), &state.host_subscription_id)
                .await
                .map_err(|error| {
                    let problem = describe_cloud_error(&error);
                    Failure::Other(error.message, problem)
                })?;
            // None yet - the command still running - is asked again next minute.
            if !namespaces.is_empty() {
                keep(&NAMESPACES, &namespaces_key, namespaces.clone());
            }
            namespaces
        }
    };
    if namespaces.is_empty() {
        return Ok(CloudStreamReadOutcome::of(
            StreamReadStatus::Read,
            0,
            Some("no event hubs yet"),
        ));
    }

    let service_name = ensure_cloud_connection_service(deps.pool, &connection_id.to_string())
        .await
        .map_err(store_failure)?
        .unwrap_or_default();
    let pull_state: Option<Value> = row.try_get("pullState").map_err(store_failure)?;
    let summary: Option<Value> = row.try_get("streamSummary").map_err(store_failure)?;
    let delivery = Delivery {
        deps,
        project_id,
        connection_id,
        context: AzureStreamContext {
            service_name,
            connection_id: connection_id.to_string(),
            resources: resources_of(deps.pool, connection_id)
                .await
                .map_err(store_failure)?,
            definitions: read_definitions(pull_state.as_ref()),
            own_reads: OwnReads::of(summary.as_ref()),
        },
        sightings: Mutex::new(Vec::new()),
        lost: Mutex::new(BTreeMap::new()),
    };
    let locked = LockedDelivery {
        lock,
        delivery: &delivery,
        reached: Mutex::new(StreamOffsets::new()),
    };
    let mut offsets =
        with_cached_offsets(deps.cache, connection_id, &namespaces, &state.offsets).await;
    let read = stream
        .read(
            &in_turn(&namespaces, &state.read_first),
            &offsets,
            CLOUD_STREAM_EVENT_HUB_MAX_BYTES_PER_READ,
            started + CLOUD_STREAM_READ_DEADLINE,
            &locked,
        )
        .await;
    // Where another read has got to since is not written over.
    let is_ours = lock.lease.is_still_held().await;
    if !is_ours.map_err(|error| Failure::Other(said(error), EventHubsProblem::Unreachable))? {
        return Err(Failure::Overtaken);
    }
    // What the ingest took before it took no more is not read again.
    let reached = match read.failed {
        Some(_) => std::mem::take(&mut *locked.reached.lock()),
        None => read.offsets.clone(),
    };
    if !reached.is_empty() || read.read_first != state.read_first {
        for (namespace, partitions) in reached {
            offsets.entry(namespace).or_default().extend(partitions);
        }
        let state = AzureCloudStreamState {
            host_subscription_id: state.host_subscription_id.clone(),
            offsets,
            read_first: read.read_first.clone(),
        };
        write_state(deps.pool, connection_id, &state)
            .await
            .map_err(store_failure)?;
    }
    let before: CloudStreamSummary = summary
        .and_then(|summary| serde_json::from_value(summary).ok())
        .unwrap_or_default();
    let name: Option<String> = row.try_get("name").map_err(store_failure)?;
    let reading = Reading {
        deps,
        stream: &stream,
        connection: AboutConnection {
            id: connection_id,
            project_id,
            name: name.as_deref().unwrap_or_default(),
        },
        host_subscription_id: &state.host_subscription_id,
        namespaces: &namespaces,
    };
    let lost = std::mem::take(&mut *delivery.lost.lock());
    reading.say_standing(&before, &read, &lost, now).await;
    if let Some(error) = &read.failed {
        return Err(Failure::Delivery(error.to_string()));
    }

    if read.events > 0 {
        let sightings = std::mem::take(&mut *delivery.sightings.lock());
        note_delivery(deps.pool, connection_id, &sightings, now).await;
    }
    let problems: Vec<_> = read
        .namespaces
        .iter()
        .filter(|namespace| namespace.problem.is_some())
        .collect();
    if let Some(first) = problems.first() {
        let problem = if problems
            .iter()
            .any(|namespace| namespace.problem == Some(EventHubsProblem::NoAccess))
        {
            EventHubsProblem::NoAccess
        } else {
            EventHubsProblem::Unreachable
        };
        note_refusal(deps.pool, connection_id, problem.as_str(), now).await;
        tracing::debug!(
            %connection_id,
            "Cloud stream: {} event hubs could not be read: {}",
            problems.len(),
            first
                .message
                .clone()
                .unwrap_or_else(|| problem.as_str().to_string())
        );
    } else {
        note_read(deps.pool, connection_id, now).await;
    }
    let status = if !problems.is_empty() && read.events == 0 {
        StreamReadStatus::Failed
    } else {
        StreamReadStatus::Read
    };
    Ok(CloudStreamReadOutcome {
        // A read that got nowhere waits for the next minute's.
        read_on_after: read.read_on_after.filter(|_| read.events > 0),
        ..CloudStreamReadOutcome::of(status, read.events, None)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn definitions_are_read_as_the_reads_keep_them() {
        let definitions = read_definitions(Some(&json!({
            "azureMetricDefinitions": {
                "Microsoft.Compute/virtualMachines": {
                    "metrics": [
                        { "name": "Percentage CPU", "aggregation": "Average", "unit": "Percent", "grain": "pt1m" },
                        { "name": "", "aggregation": "Average" },
                        { "name": "Disk Read Bytes" }
                    ]
                },
                "Microsoft.Web/sites": { "metrics": "none" }
            }
        })));
        assert_eq!(definitions.len(), 1);
        let vm = definitions
            .get("microsoft.compute/virtualmachines")
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            vm.get("percentage cpu"),
            Some(&AzureStreamMetricDefinition {
                name: "Percentage CPU".to_string(),
                aggregation: "Average".to_string(),
                unit: "Percent".to_string(),
                grain: "PT1M".to_string(),
            })
        );
        assert_eq!(vm.len(), 1);
        assert!(read_definitions(None).is_empty());
    }

    #[test]
    fn a_read_begins_where_the_last_one_had_no_time_left() {
        let hub = |name: &str| EventHubNamespace {
            name: name.to_string(),
            region: name.to_string(),
            host: format!("{name}.servicebus.windows.net"),
        };
        let hubs = ["eastus", "uksouth", "westeurope", "westus"].map(hub);
        let order = |read_first: &[&str]| -> Vec<String> {
            let read_first: Vec<String> =
                read_first.iter().map(|name| (*name).to_string()).collect();
            let in_turn = in_turn(&hubs, &read_first);
            in_turn.into_iter().map(|hub| hub.name).collect()
        };
        assert_eq!(order(&[]), ["eastus", "uksouth", "westeurope", "westus"]);
        assert_eq!(
            order(&["westus", "gone", "westeurope"]),
            ["westus", "westeurope", "eastus", "uksouth"]
        );
    }

    #[test]
    fn a_chunk_never_splits_a_resource() {
        let resource = |count: usize| DeliveredResource {
            resource: json!({ "count": count }),
            count,
        };
        let resources = [6, 5, 20, 1].map(resource).to_vec();
        let chunks = chunk(resources, 10);
        assert_eq!(
            chunks,
            vec![
                vec![json!({ "count": 6 })],
                vec![json!({ "count": 5 })],
                vec![json!({ "count": 20 })],
                vec![json!({ "count": 1 })],
            ]
        );
        let chunks = chunk([3, 3, 5].map(resource).to_vec(), 10);
        assert_eq!(chunks.len(), 2);
    }

    #[tokio::test]
    async fn cloud_streams_reader_caches_offsets_delivery_and_pg_skip_error_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        reset();
        // Cache keep/kept eviction beyond MAX_CACHED_CONNECTIONS
        for i in 0..=(MAX_CACHED_CONNECTIONS + 2) {
            keep(&NAMESPACES, &format!("k-{i}"), Vec::new());
        }
        assert!(kept(&NAMESPACES, "k-0", NAMESPACES_TTL).is_none());
        assert!(kept(
            &NAMESPACES,
            &format!("k-{}", MAX_CACHED_CONNECTIONS + 2),
            NAMESPACES_TTL
        )
        .is_some());
        reset();

        // read_definitions with numeric and bool values
        let defs = read_definitions(Some(&json!({
            "azureMetricDefinitions": {
                "Microsoft.Storage/storageAccounts": {
                    "metrics": [{"name": 42, "aggregation": true, "unit": 1, "grain": "pt5m"}]
                }
            }
        })));
        assert_eq!(defs.len(), 1);

        // with_cached_offsets: nothing kept, then higher/lower/invalid values
        let cid = Uuid::new_v4();
        let ns = EventHubNamespace {
            name: "ns1".into(),
            region: "eastus".into(),
            host: "ns1.servicebus.windows.net".into(),
        };
        let mut stored = StreamOffsets::new();
        stored.insert("ns1".into(), BTreeMap::from([(0, 10), (1, 50)]));
        let cache = ou_cache::LocalCacheBackend::new(100);
        let none_kept = with_cached_offsets(&cache, cid, std::slice::from_ref(&ns), &stored).await;
        assert_eq!(none_kept["ns1"][&0], 10);

        cache
            .set(
                &cached_offset_key(cid, "ns1", 0),
                "25".into(),
                CACHED_OFFSET_TTL,
            )
            .await?;
        cache
            .set(
                &cached_offset_key(cid, "ns1", 1),
                "5".into(),
                CACHED_OFFSET_TTL,
            )
            .await?;
        cache
            .set(
                &cached_offset_key(cid, "ns1", 2),
                "not-a-num".into(),
                CACHED_OFFSET_TTL,
            )
            .await?;
        let merged = with_cached_offsets(&cache, cid, std::slice::from_ref(&ns), &stored).await;
        assert_eq!(merged["ns1"][&0], 25);
        assert_eq!(merged["ns1"][&1], 50);
        assert!(!merged["ns1"].contains_key(&2));

        // Real PG paths for try_read_azure / read_azure / resources_of / write_state / Delivery
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let conn_aws = Uuid::new_v4();
        let conn_az = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'StreamProj', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("sp-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets", "isEnabled", "streamKeyCreatedAt", "createdAt", "updatedAt", "version")
               VALUES ($1, $3, 'AWS', 'aws', '{}'::jsonb, TRUE, NOW(), NOW(), NOW(), 1),
                      ($2, $3, 'AZ', 'azure', '{}'::jsonb, TRUE, NOW(), NOW(), NOW(), 1)"#,
        )
        .bind(conn_aws)
        .bind(conn_az)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudResource" (
                   "_id", "projectId", "cloudConnectionId", "name", "slug", "resourceIdentifier", "providerResourceId",
                   "cloudProvider", "cloudResourceType", "cloudResourceGroup", "cloudRegion",
                   "cloudAccountId", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, 'vm1', $4, '/subscriptions/s1/vm1', '/subscriptions/s1/vm1', 'azure', 'Microsoft.Compute/virtualMachines', 'rg1', 'EastUS', 'SUB-1', NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(conn_az)
        .bind(format!("az-vm-{}", Uuid::new_v4().simple()))
        .execute(&pool)
        .await?;

        let r1 = resources_of(&pool, conn_az).await?;
        assert_eq!(r1.len(), 1);
        let r2 = resources_of(&pool, conn_az).await?;
        assert_eq!(r2.len(), 1);

        #[derive(Debug)]
        struct StubAdmission(Result<bool, String>);
        #[async_trait]
        impl StreamAdmission for StubAdmission {
            async fn is_admitted(&self, _project_id: Uuid) -> Result<bool, String> {
                self.0.clone()
            }
        }
        #[derive(Debug)]
        struct StubConnector;
        #[async_trait]
        impl super::super::event_hubs::KafkaConnector for StubConnector {
            async fn connect(
                &self,
                _host: &str,
                _port: u16,
                _timeout: Duration,
            ) -> Result<
                Box<dyn super::super::event_hubs::KafkaStream>,
                super::super::kafka_client::KafkaClientError,
            > {
                Err(super::super::kafka_client::KafkaClientError::Connection(
                    "stub".into(),
                ))
            }
        }
        #[derive(Debug)]
        struct StubImporter(bool);
        #[async_trait]
        impl ou_workers::TelemetryImporter for StubImporter {
            async fn admit(&self, _project_id: Uuid) -> Result<bool, String> {
                Ok(true)
            }
            async fn import_metrics(
                &self,
                _project_id: Uuid,
                _source: &str,
                _payload: &Value,
            ) -> Result<usize, String> {
                if self.0 {
                    Ok(1)
                } else {
                    Err("queue full".into())
                }
            }
            async fn import_logs(
                &self,
                _project_id: Uuid,
                _source: &str,
                _payload: &Value,
            ) -> Result<usize, String> {
                if self.0 {
                    Ok(1)
                } else {
                    Err("queue full".into())
                }
            }
        }

        let clouds = Clouds::local(
            "http://127.0.0.1:1",
            crate::cloud_savings::aws::AwsKeys {
                access_key_id: "k".into(),
                secret_access_key: "s".into(),
                session_token: None,
            },
        )?;
        let ok_imp = StubImporter(true);
        let conn_stub = StubConnector;
        let adm_yes = StubAdmission(Ok(true));
        let deps = StreamReadDeps {
            pool: &pool,
            clouds: &clouds,
            connector: &conn_stub,
            importer: &ok_imp,
            admission: &adm_yes,
            cache: &cache,
            mail: None,
            encryption_secret: "",
            previous_encryption_secret: None,
        };
        let now = Utc::now();

        // Missing connection -> Skipped
        assert_eq!(
            read_azure(&deps, Uuid::new_v4(), now).await.status,
            StreamReadStatus::Skipped
        );
        // Non-azure -> Skipped
        assert_eq!(
            read_azure(&deps, conn_aws, now).await.status,
            StreamReadStatus::Skipped
        );
        // Missing streamState -> Skipped
        assert_eq!(
            read_azure(&deps, conn_az, now).await.status,
            StreamReadStatus::Skipped
        );

        // Set streamState via write_state
        let st = AzureCloudStreamState {
            host_subscription_id: "11111111-1111-1111-1111-111111111111".into(),
            read_first: vec!["oneuptime-8f3c2a1b-westus".to_string()],
            ..AzureCloudStreamState::default()
        };
        write_state(&pool, conn_az, &st).await?;

        // Admission denied -> Skipped
        let adm_no = StubAdmission(Ok(false));
        let deps_no = StreamReadDeps {
            admission: &adm_no,
            ..deps
        };
        assert_eq!(
            read_azure(&deps_no, conn_az, now).await.status,
            StreamReadStatus::Skipped
        );

        // What the project may have could not be read: nothing is said on the connection, and the
        // events are read next minute.
        let adm_err = StubAdmission(Err("down".into()));
        let deps_err = StreamReadDeps {
            admission: &adm_err,
            ..deps
        };
        let not_known = read_azure(&deps_err, conn_az, now).await;
        assert_eq!(not_known.status, StreamReadStatus::Failed);
        assert_eq!(not_known.reason, Some("queue"));

        // Missing Azure creds -> Failed (note_refusal)
        assert_eq!(
            read_azure(&deps, conn_az, now).await.status,
            StreamReadStatus::Failed
        );

        // Delivery::on_offset & Delivery::deliver
        let delivery = Delivery {
            deps: &deps,
            project_id: pid,
            connection_id: conn_az,
            context: AzureStreamContext {
                service_name: "svc".into(),
                connection_id: conn_az.to_string(),
                resources: r1,
                definitions: defs,
                own_reads: OwnReads::default(),
            },
            sightings: Mutex::new(Vec::new()),
            lost: Mutex::new(BTreeMap::new()),
        };
        delivery.on_offset("ns1", 3, 99).await;
        assert_eq!(
            cache.get(&cached_offset_key(conn_az, "ns1", 3)).await?,
            Some("99".into())
        );
        // What was let go of is counted, and read from the first event that is still there.
        delivery.on_lost(&ns, 3, 21, 120).await;
        delivery.on_lost(&ns, 4, 2, 2).await;
        assert_eq!(
            *delivery.lost.lock(),
            BTreeMap::from([("eastus".to_string(), 23)])
        );
        assert_eq!(
            cache.get(&cached_offset_key(conn_az, "ns1", 3)).await?,
            Some("120".into())
        );
        delivery
            .deliver(EventHubBatch {
                namespace: &ns,
                partition: 0,
                records: Vec::new(),
            })
            .await
            .map_err(|e| e.to_string())?;
        assert!(said(CronLeaseError::Backend("lease lost".into())).contains("lease lost"));
        assert!(matches!(
            store_failure(sqlx::Error::RowNotFound),
            Failure::Other(_, EventHubsProblem::Unreachable)
        ));
        reset();
        Ok(())
    }
}
