//! One read of an Azure connection's event hubs (Node's `CloudStreamReader.ts` and
//! `AzureEventHubsIngestService.ts`, #14928).
//!
//! `CloudStream:ReadDueEventHubs` queues one every minute for every Azure connection that is on
//! and streams; `CloudStream:ReadEventHubs` runs it, one per connection at a time. A read:
//!
//! 1. holds to the project as every ingest path does - a plan with telemetry, a project not
//!    blocked, one that may be billed - else it reads nothing, says why on the connection, and
//!    Event Hubs keeps the events for when it may;
//! 2. finds the connection's namespaces, kept five minutes once there are some;
//! 3. reads each from where the last read stopped - Postgres's `streamState`, or the newer
//!    offsets the shared cache holds of a read that stopped before it wrote them - within
//!    [`CLOUD_STREAM_EVENT_HUB_MAX_BYTES_PER_READ`] and [`CLOUD_STREAM_READ_DEADLINE`];
//! 4. decodes each fetch's events against the connection's telemetry service, its resources as
//!    its reads wrote them and the metric definitions its reads keep, hands them to the
//!    telemetry ingest - drop filters, scrub rules, pipelines, retention and billing apply as
//!    to any other telemetry - and only once they are taken moves the partition's offset: in
//!    the shared cache at once, so a read that stops half way never ingests an event twice,
//!    and in Postgres when it is done;
//! 5. notes on the connection what came from where, that it read, or why it could not.
//!
//! The project is the connection's: nothing an event says changes where it is written. A read
//! never fails its job: a failure is said on the connection and logged.

use super::azure::{
    read_azure_cloud_stream_state, AzureCloudStreamState, StreamOffsets,
    AZURE_CLOUD_STREAM_MAX_PARTITIONS, CLOUD_STREAM_EVENT_HUB_MAX_BYTES_PER_READ,
};
use super::diagnostic_records::{
    decode_azure_diagnostic_events, AzureStreamContext, AzureStreamMetricDefinition,
    AzureStreamResource, DeliveredResource, StreamSighting,
};
use super::event_hubs::{
    describe_cloud_error, EventHubBatch, EventHubNamespace, EventHubsDelivery, EventHubsProblem,
    EventHubsStream, KafkaConnector,
};
use super::stream_summary::{note_delivery, note_read, note_refusal};
use crate::cloud_savings::cloud::ConnectionSettings;
use crate::cloud_savings::clouds::Clouds;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_telemetry::cloud_connection_service::ensure_cloud_connection_service;
use ou_workers::TelemetryImporter;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

/// How long a read may read.
pub const CLOUD_STREAM_READ_DEADLINE: Duration = Duration::from_secs(45);
/// How long a connection's namespaces are kept once there are some.
const NAMESPACES_TTL: Duration = Duration::from_secs(5 * 60);
/// How long a connection's resources are kept.
const RESOURCES_TTL: Duration = Duration::from_secs(10 * 60);
/// The most connections whose namespaces and resources are kept.
const MAX_CACHED_CONNECTIONS: usize = 1000;
/// The most resources of one connection read for linking events.
const MAX_RESOURCES: i64 = 10_000;
/// Where the shared cache keeps the offsets a read reached before it wrote them.
const CACHED_OFFSET_PREFIX: &str = "cloudstream:eventhub:";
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
}

impl CloudStreamReadOutcome {
    fn of(status: StreamReadStatus, events: usize, reason: Option<&'static str>) -> Self {
        Self {
            status,
            events,
            reason,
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
    /// The shared cache, where there is one.
    pub cache: Option<&'a dyn CacheBackend>,
    /// The key a connection's secrets are encrypted with.
    pub encryption_secret: &'a str,
    /// The one before it, while secrets are moved to the new one.
    pub previous_encryption_secret: Option<&'a str>,
}

impl std::fmt::Debug for StreamReadDeps<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamReadDeps")
            .field("has_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

/// What this process keeps of a connection, with when it was read.
type Kept<T> = Mutex<HashMap<String, (Instant, T)>>;

static NAMESPACES: LazyLock<Kept<Vec<EventHubNamespace>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static RESOURCES: LazyLock<Kept<HashMap<String, AzureStreamResource>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn kept<T: Clone>(store: &Kept<T>, key: &str, ttl: Duration) -> Option<T> {
    store
        .lock()
        .get(key)
        .filter(|(at, _)| at.elapsed() < ttl)
        .map(|(_, value)| value.clone())
}

fn keep<T>(store: &Kept<T>, key: &str, value: T) {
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
pub fn reset() {
    NAMESPACES.lock().clear();
    RESOURCES.lock().clear();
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
           LIMIT $2"#,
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
    format!("{CACHED_OFFSET_PREFIX}{connection_id}:{namespace}:{partition}")
}

/// The offsets to read from: Postgres's, or the shared cache's where a read moved them on and
/// stopped before it wrote them to Postgres (`withRedisOffsets`).
async fn with_cached_offsets(
    cache: Option<&dyn CacheBackend>,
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
    let Some(cache) = cache else {
        return offsets;
    };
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
fn chunk(resources: &[DeliveredResource], limit: usize) -> Vec<Vec<Value>> {
    let mut chunks = Vec::new();
    let mut current: Vec<Value> = Vec::new();
    let mut count = 0;
    for delivered in resources {
        if !current.is_empty() && count + delivered.count > limit {
            chunks.push(std::mem::take(&mut current));
            count = 0;
        }
        current.push(delivered.resource.clone());
        count += delivered.count;
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// Each fetch's events, decoded and ingested; each partition's offset kept in the shared cache
/// once its events are (`AzureEventHubsIngestService.deliver` and the reader's `onOffset`).
struct Delivery<'a> {
    deps: &'a StreamReadDeps<'a>,
    project_id: Uuid,
    connection_id: Uuid,
    context: AzureStreamContext,
    sightings: Mutex<Vec<StreamSighting>>,
}

#[async_trait]
impl EventHubsDelivery for Delivery<'_> {
    async fn deliver(&self, batch: EventHubBatch<'_>) -> Result<(), String> {
        let decoded = decode_azure_diagnostic_events(
            &batch.records,
            &self.context,
            &batch.namespace.region,
            Utc::now().timestamp_millis(),
        );
        let source = self.connection_id.to_string();
        for resources in chunk(&decoded.resource_metrics, MAX_DATAPOINTS_PER_JOB) {
            self.deps
                .importer
                .import_metrics(
                    self.project_id,
                    &source,
                    &json!({ "resourceMetrics": resources }),
                )
                .await?;
        }
        for resources in chunk(&decoded.resource_logs, MAX_LOG_RECORDS_PER_JOB) {
            self.deps
                .importer
                .import_logs(
                    self.project_id,
                    &source,
                    &json!({ "resourceLogs": resources }),
                )
                .await?;
        }
        self.sightings.lock().extend(decoded.sightings);
        Ok(())
    }

    async fn on_offset(&self, namespace: &str, partition: i32, offset: i64) {
        if let Some(cache) = self.deps.cache {
            // Postgres has them at the end of the read.
            let _ = cache
                .set(
                    &cached_offset_key(self.connection_id, namespace, partition),
                    offset.to_string(),
                    CACHED_OFFSET_TTL,
                )
                .await;
        }
    }
}

/// The offsets reached, kept with the event hubs' subscription - unless streaming was stopped
/// while the read ran (`writeOffsets`).
async fn write_offsets(
    pool: &PgPool,
    connection_id: Uuid,
    state: &AzureCloudStreamState,
    offsets: StreamOffsets,
) -> Result<(), sqlx::Error> {
    let state = AzureCloudStreamState {
        host_subscription_id: state.host_subscription_id.clone(),
        offsets,
    };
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

/// One read of a connection's event hubs (`readAzure`).
pub async fn read_azure(
    deps: &StreamReadDeps<'_>,
    connection_id: Uuid,
    now: DateTime<Utc>,
) -> CloudStreamReadOutcome {
    match try_read_azure(deps, connection_id, now).await {
        Ok(outcome) => outcome,
        Err(Failure::Delivery(message)) => {
            // The ingest could not take what was read: OneUptime's trouble, not the
            // connection's. Nothing is said on it; what the shared cache holds of the fetches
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
    }
}

enum Failure {
    Delivery(String),
    Other(String, EventHubsProblem),
}

fn store_failure(error: sqlx::Error) -> Failure {
    Failure::Other(error.to_string(), EventHubsProblem::Unreachable)
}

async fn try_read_azure(
    deps: &StreamReadDeps<'_>,
    connection_id: Uuid,
    now: DateTime<Utc>,
) -> Result<CloudStreamReadOutcome, Failure> {
    let started = Instant::now();
    let row = sqlx::query(
        r#"SELECT "projectId", "provider", "isEnabled", "config",
                  "secrets"::text AS "secretsText", "streamState", "pullState",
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
        .map_err(|error| Failure::Other(error, EventHubsProblem::Unreachable))?;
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
    let stream = EventHubsStream {
        clouds: deps.clouds,
        settings: &settings,
        us_government: settings.config_text("cloud").eq_ignore_ascii_case("usgov"),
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
        },
        sightings: Mutex::new(Vec::new()),
    };
    let mut offsets =
        with_cached_offsets(deps.cache, connection_id, &namespaces, &state.offsets).await;
    let read = stream
        .read(
            &namespaces,
            &offsets,
            CLOUD_STREAM_EVENT_HUB_MAX_BYTES_PER_READ,
            started + CLOUD_STREAM_READ_DEADLINE,
            &delivery,
        )
        .await
        .map_err(|error| Failure::Delivery(error.to_string()))?;
    offsets.extend(read.offsets.clone());
    write_offsets(deps.pool, connection_id, &state, offsets)
        .await
        .map_err(store_failure)?;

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
    Ok(CloudStreamReadOutcome::of(
        if !problems.is_empty() && read.events == 0 {
            StreamReadStatus::Failed
        } else {
            StreamReadStatus::Read
        },
        read.events,
        None,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_chunk_never_splits_a_resource() {
        let resource = |count: usize| DeliveredResource {
            resource: json!({ "count": count }),
            count,
        };
        let chunks = chunk(&[resource(6), resource(5), resource(20), resource(1)], 10);
        assert_eq!(
            chunks,
            vec![
                vec![json!({ "count": 6 })],
                vec![json!({ "count": 5 })],
                vec![json!({ "count": 20 })],
                vec![json!({ "count": 1 })],
            ]
        );
        let chunks = chunk(&[resource(3), resource(3), resource(5)], 10);
        assert_eq!(chunks.len(), 2);
    }
}
