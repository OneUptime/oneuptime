//! Tests of reading an Azure connection's event hubs (#14928, Node's `AzureEventHubsStream`),
//! against a fake Microsoft Entra ID and Resource Manager and a fake Event Hubs broker:
//! - the namespaces are the connection's own, provisioned, from its stream's resource group,
//!   and none while that group is not made;
//! - a first read takes each partition from its earliest event, signed in with a token for the
//!   namespace itself, and hands each fetch's events on before its offset moves;
//! - a later read carries on from the stored offsets, and from the earliest again where an
//!   offset is no longer the partition's;
//! - event hubs that hold more than one read takes are read side by side and at once again, those
//!   a read had no time for are named, and what was let go of unread is told (#18736);
//! - a refused token is no access, said on the namespace; events the caller could not take fail
//!   the read, and their partition's offset stays;
//! - a connection's read (`CloudStream:ReadEventHubs`, on PostgreSQL) ingests its events as the
//!   project's metrics and logs, keeps where it got to and says what came from where on the
//!   connection; the next read carries on from there; a project that may not take telemetry is
//!   not read, and events the ingest could not take are read again; it says which event hubs are
//!   behind and what they let go of, and its project's owner is emailed (#18736);
//! - one read of a connection waits or runs at a time, and of two that run all the same only one
//!   ingests (#18679);
//! - a batch packed in several gzip streams is read whole, and one that cannot be read is passed
//!   over and logged (#18816);
//! - each delivery is counted, timed and sized in OneUptime's own metrics (#19306).

use super::cloud_savings_pg::mail_kept;
use super::logged::logged_while;
use super::many_cloud_resources;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use flate2::write::GzEncoder;
use flate2::Compression;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_streams::azure::StreamOffsets;
use ou_domain_core::cloud_streams::event_hubs::{
    EventHubBatch, EventHubNamespace, EventHubsDelivery, EventHubsProblem, EventHubsStream,
    KafkaConnector, KafkaStream, AZURE_EVENT_HUBS_PORTIONS_AT_ONCE as AT_ONCE,
};
use ou_domain_core::cloud_streams::kafka_client::KafkaClientError;
use ou_domain_core::cloud_streams::kafka_protocol::{crc32c, KafkaReader, KafkaWriter};
use ou_domain_core::cloud_streams::reader::{
    self, read_azure, CloudStreamReadOutcome, StreamAdmission, StreamReadDeps, StreamReadStatus,
};
use ou_domain_core::infra_jobs::connection_reads::enqueue_due_azure_event_hubs;
use ou_domain_core::live_clients::WORKER_QUEUE_NAME;
use ou_jobs::{ClaimedJob, PgJobQueue};
use ou_notifications::email_service::MailService;
use ou_runtime::app_metrics::telemetry_ingest;
use ou_runtime::job_places::JobPlaces;
use ou_workers::TelemetryImporter;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::Notify;
use tokio::time::Instant;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const CONNECTION: &str = "8f3c2a1b-0d4e-4f5a-9b6c-7d8e9f0a1b2c";
const SUBSCRIPTION: &str = "11111111-2222-3333-4444-555555555555";
const NAMESPACE: &str = "oneuptime-8f3c2a1b-eastus";
const HOST: &str = "oneuptime-8f3c2a1b-eastus.servicebus.windows.net";
const ARM_TOKEN: &str = "arm-token";
const HUB_TOKEN: &str = "hub-token";

// ---------------------------------------------------------------------------------------
// The fake Microsoft Entra ID and Resource Manager
// ---------------------------------------------------------------------------------------

#[derive(Default)]
struct FakeAzure {
    /// The scopes tokens were asked for.
    scopes: Mutex<Vec<String>>,
}

fn answer(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

async fn handle(
    State(fake): State<Arc<FakeAzure>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    if path.starts_with("/azure-login/") {
        let form = String::from_utf8_lossy(&body).to_string();
        let scope = form
            .split('&')
            .find_map(|pair| pair.strip_prefix("scope="))
            .map(|scope| {
                percent_encoding::percent_decode_str(scope)
                    .decode_utf8_lossy()
                    .to_string()
            })
            .unwrap_or_default();
        fake.scopes.lock().push(scope.clone());
        let token = if scope.contains("servicebus") {
            HUB_TOKEN
        } else {
            ARM_TOKEN
        };
        return answer(
            StatusCode::OK,
            json!({ "access_token": token, "expires_in": 3600 }),
        );
    }
    let bearer = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    if bearer != format!("Bearer {ARM_TOKEN}") {
        return answer(
            StatusCode::UNAUTHORIZED,
            json!({ "error": { "message": "no" } }),
        );
    }
    if path
        == format!(
            "/azure/subscriptions/{SUBSCRIPTION}/resourceGroups/oneuptime-stream-8f3c2a1b/providers/Microsoft.EventHub/namespaces"
        )
    {
        return answer(
            StatusCode::OK,
            json!({ "value": [
                { "name": "oneuptime-8f3c2a1b-westeurope", "properties": { "provisioningState": "Creating" } },
                { "name": "oneuptime-00000000-eastus", "properties": { "provisioningState": "Succeeded" } },
                { "name": "OneUptime-8f3c2a1b-EastUS", "properties": { "provisioningState": "Succeeded" } },
                { "name": "oneuptime-8f3c2a1b-centralus" }
            ]}),
        );
    }
    if path
        == format!(
            "/azure/subscriptions/{READ_SUBSCRIPTION}/resourceGroups/oneuptime-stream-8f3c2a1b/providers/Microsoft.EventHub/namespaces"
        )
    {
        return answer(
            StatusCode::OK,
            json!({ "value": [
                { "name": NAMESPACE, "properties": { "provisioningState": "Succeeded" } }
            ]}),
        );
    }
    if path
        == format!(
            "/azure/subscriptions/{READ_SUBSCRIPTION}/resourceGroups/oneuptime-stream-8f3c2a1b/providers/Microsoft.EventHub/namespaces/{NAMESPACE}/eventhubs/oneuptime"
        )
    {
        return answer(
            StatusCode::OK,
            json!({ "name": "oneuptime", "properties": {
                "messageRetentionInDays": 1,
                "retentionDescription": { "cleanupPolicy": "Delete", "retentionTimeInHours": 24 }
            }}),
        );
    }
    answer(
        StatusCode::NOT_FOUND,
        json!({ "error": { "code": "ResourceGroupNotFound", "message": "Not found." } }),
    )
}

async fn start_fake_azure() -> Result<(Arc<FakeAzure>, String), AnyError> {
    let fake = Arc::new(FakeAzure::default());
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((fake, format!("http://{address}")))
}

// ---------------------------------------------------------------------------------------
// The fake Event Hubs broker
// ---------------------------------------------------------------------------------------

/// What the broker holds: each partition's earliest offset and its events from there.
struct Broker {
    partitions: BTreeMap<i32, (i64, Vec<&'static str>)>,
    /// What stands in the place of a partition's events: their batches as they are, and the
    /// offset behind the last one.
    packed: Mutex<BTreeMap<i32, (Vec<u8>, i64)>>,
    /// The token it takes.
    token: &'static str,
    /// The tokens it was signed in with.
    tokens: Mutex<Vec<String>>,
    /// The most events of a partition one fetch brings, and how long it asks to wait after it.
    events_per_fetch: usize,
    throttle_ms: i32,
    /// Of how many partitions one fetch brings events, and whether its answer names the others.
    partitions_per_fetch: usize,
    names_the_others: bool,
    /// How many fetches it answered.
    fetches: AtomicUsize,
}

fn varint(value: i64) -> Vec<u8> {
    let mut zigzag = ((value << 1) ^ (value >> 63)) as u64;
    let mut out = Vec::new();
    loop {
        let byte = (zigzag & 0x7f) as u8;
        zigzag >>= 7;
        if zigzag == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// The records of a v2 batch of `values`, not packed.
fn records(values: &[&str]) -> Result<Vec<u8>, AnyError> {
    let mut records = Vec::new();
    for (index, value) in values.iter().enumerate() {
        let index = i64::try_from(index)?;
        let mut record = vec![0u8];
        record.extend(varint(index));
        record.extend(varint(index));
        record.extend(varint(-1));
        record.extend(varint(i64::try_from(value.len())?));
        record.extend(value.as_bytes());
        record.extend(varint(0));
        records.extend(varint(i64::try_from(record.len())?));
        records.extend(record);
    }
    Ok(records)
}

/// `data` packed with gzip, as one stream.
fn gzip(data: &[u8]) -> Result<Vec<u8>, AnyError> {
    let mut packed = GzEncoder::new(Vec::new(), Compression::default());
    packed.write_all(data)?;
    Ok(packed.finish()?)
}

/// A v2 batch of `values` from `base_offset`.
fn batch(base_offset: i64, values: &[&str]) -> Result<Vec<u8>, AnyError> {
    let count = i32::try_from(values.len())?;
    framed(base_offset, 0, count, &records(values)?)
}

/// A v2 batch of `count` records from `base_offset`, packed as its `attributes` say.
fn framed(
    base_offset: i64,
    attributes: i16,
    count: i32,
    records: &[u8],
) -> Result<Vec<u8>, AnyError> {
    let mut checked = KafkaWriter::new();
    checked
        .int16(attributes)
        .int32(count - 1)
        .int64(1_766_000_000_000)
        .int64(1_766_000_000_000)
        .int64(-1)
        .int16(-1)
        .int32(-1)
        .int32(count)
        .raw(records);
    let checked = checked.into_bytes();
    let mut inner = KafkaWriter::new();
    inner
        .int32(0)
        .int8(2)
        .raw(&crc32c(&checked).to_be_bytes())
        .raw(&checked);
    let inner = inner.into_bytes();
    let mut framed = KafkaWriter::new();
    framed
        .int64(base_offset)
        .int32(i32::try_from(inner.len())?)
        .raw(&inner);
    Ok(framed.into_bytes())
}

impl Broker {
    fn holding(partitions: BTreeMap<i32, (i64, Vec<&'static str>)>) -> Self {
        Self {
            partitions,
            packed: Mutex::default(),
            token: HUB_TOKEN,
            tokens: Mutex::new(Vec::new()),
            events_per_fetch: usize::MAX,
            throttle_ms: 0,
            partitions_per_fetch: usize::MAX,
            names_the_others: true,
            fetches: AtomicUsize::new(0),
        }
    }

    fn latest(&self, partition: i32) -> i64 {
        if let Some((_, latest)) = self.packed.lock().get(&partition) {
            return *latest;
        }
        self.partitions
            .get(&partition)
            .map_or(0, |(first, events)| {
                first + i64::try_from(events.len()).unwrap_or(0)
            })
    }

    /// The answer's body to one request.
    fn answer(&self, api_key: i16, body: &[u8]) -> Result<Vec<u8>, AnyError> {
        let mut request = KafkaReader::new(body, 0);
        let mut out = KafkaWriter::new();
        match api_key {
            18 => {
                out.int16(0).array_count(6)?;
                for (key, max) in [(1, 11), (2, 5), (3, 9), (17, 1), (18, 3), (36, 2)] {
                    out.int16(key).int16(0).int16(max);
                }
            }
            17 => {
                out.int16(0).array_count(1)?.string(Some("OAUTHBEARER"))?;
            }
            36 => {
                let message = request.bytes()?.map(<[u8]>::to_vec).unwrap_or_default();
                let message = String::from_utf8_lossy(&message).to_string();
                let token = message
                    .split("auth=Bearer ")
                    .nth(1)
                    .and_then(|rest| rest.split('\u{1}').next())
                    .unwrap_or("")
                    .to_string();
                self.tokens.lock().push(token.clone());
                if token == self.token {
                    out.int16(0).string(None)?;
                } else {
                    out.int16(58).string(Some("Invalid token."))?;
                }
            }
            3 => {
                out.array_count(1)?
                    .int32(0)
                    .string(Some(HOST))?
                    .int32(9093)
                    .string(None)?
                    .int32(0)
                    .array_count(1)?
                    .int16(0)
                    .string(Some("oneuptime"))?
                    .int8(0)
                    .array_count(self.partitions.len())?;
                for partition in self.partitions.keys() {
                    out.int16(0)
                        .int32(*partition)
                        .int32(0)
                        .array_count(0)?
                        .array_count(0)?;
                }
            }
            2 => {
                request.int32()?;
                request.array_count(10)?;
                let topic = request.string()?.unwrap_or_default();
                let count = request.array_count(100)?.unwrap_or(0);
                out.array_count(1)?
                    .string(Some(&topic))?
                    .array_count(count)?;
                for _ in 0..count {
                    let partition = request.int32()?;
                    let timestamp = request.int64()?;
                    let offset = if timestamp == -2 {
                        self.partitions
                            .get(&partition)
                            .map_or(0, |(first, _)| *first)
                    } else {
                        self.latest(partition)
                    };
                    out.int32(partition).int16(0).int64(-1).int64(offset);
                }
            }
            1 => {
                for _ in 0..4 {
                    request.int32()?;
                }
                request.int8()?;
                request.array_count(10)?;
                let topic = request.string()?.unwrap_or_default();
                let mut answers = Vec::new();
                let mut room = self.partitions_per_fetch;
                for _ in 0..request.array_count(100)?.unwrap_or(0) {
                    let partition = request.int32()?;
                    let offset = request.int64()?;
                    request.int32()?;
                    let (first, events) = self
                        .partitions
                        .get(&partition)
                        .cloned()
                        .unwrap_or((0, Vec::new()));
                    let skip = usize::try_from(offset - first).unwrap_or(0);
                    let brought = events.iter().skip(skip).take(self.events_per_fetch);
                    let values: Vec<&str> = brought.copied().collect();
                    let packed = self.packed.lock().get(&partition).cloned();
                    let records = match packed {
                        _ if room == 0 => Vec::new(),
                        Some((batches, latest)) if offset < latest => batches,
                        None if !values.is_empty() => batch(offset, &values)?,
                        _ => Vec::new(),
                    };
                    if room == 0 && !self.names_the_others {
                        continue;
                    }
                    room -= usize::from(!records.is_empty());
                    let mut answer = KafkaWriter::new();
                    answer
                        .int32(partition)
                        .int16(0)
                        .int64(self.latest(partition))
                        .int64(self.latest(partition))
                        .array_count(0)?
                        .bytes(Some(&records))?;
                    answers.push(answer.into_bytes());
                }
                out.int32(self.throttle_ms)
                    .array_count(1)?
                    .string(Some(&topic))?
                    .array_count(answers.len())?
                    .raw(&answers.concat());
                self.fetches.fetch_add(1, Ordering::Relaxed);
            }
            other => return Err(format!("the broker was sent request {other}").into()),
        }
        Ok(out.into_bytes())
    }
}

async fn serve(mut stream: DuplexStream, broker: Arc<Broker>) -> TestResult {
    loop {
        let mut size = [0u8; 4];
        if stream.read_exact(&mut size).await.is_err() {
            return Ok(());
        }
        let mut frame = vec![0u8; usize::try_from(i32::from_be_bytes(size))?];
        stream.read_exact(&mut frame).await?;
        let mut header = KafkaReader::new(&frame, 0);
        let api_key = header.int16()?;
        header.int16()?;
        let correlation_id = header.int32()?;
        header.string()?;
        let body = broker.answer(api_key, frame.get(header.position()..).unwrap_or_default())?;
        let mut answer = KafkaWriter::new();
        answer
            .int32(i32::try_from(body.len() + 4)?)
            .int32(correlation_id)
            .raw(&body);
        stream.write_all(&answer.into_bytes()).await?;
    }
}

/// Opens an in-memory stream to the broker, and notes where it was asked to go.
struct FakeConnector {
    broker: Arc<Broker>,
    /// The hosts that have a broker of their own.
    others: BTreeMap<String, Arc<Broker>>,
    dialed: Mutex<Vec<(String, u16)>>,
}

impl FakeConnector {
    fn to(broker: Arc<Broker>) -> Self {
        Self {
            broker,
            others: BTreeMap::new(),
            dialed: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl KafkaConnector for FakeConnector {
    async fn connect(
        &self,
        host: &str,
        port: u16,
        _timeout: Duration,
    ) -> Result<Box<dyn KafkaStream>, KafkaClientError> {
        self.dialed.lock().push((host.to_string(), port));
        let (client, server) = tokio::io::duplex(1 << 20);
        let broker = self.others.get(host).unwrap_or(&self.broker);
        tokio::spawn(serve(server, Arc::clone(broker)));
        Ok(Box::new(client))
    }
}

/// Opens the stream once `go_on` says so: a read stands still there.
struct HeldConnector<'a> {
    connector: &'a FakeConnector,
    arrived: Notify,
    go_on: Notify,
}

impl<'a> HeldConnector<'a> {
    fn new(connector: &'a FakeConnector) -> Self {
        Self {
            connector,
            arrived: Notify::new(),
            go_on: Notify::new(),
        }
    }
}

#[async_trait]
impl KafkaConnector for HeldConnector<'_> {
    async fn connect(
        &self,
        host: &str,
        port: u16,
        timeout: Duration,
    ) -> Result<Box<dyn KafkaStream>, KafkaClientError> {
        self.arrived.notify_one();
        self.go_on.notified().await;
        self.connector.connect(host, port, timeout).await
    }
}

/// Namespaces that stand still until the time to reach them is over; the others are reached.
struct StallingConnector<'a> {
    connector: &'a FakeConnector,
    stalled: Vec<String>,
}

#[async_trait]
impl KafkaConnector for StallingConnector<'_> {
    async fn connect(
        &self,
        host: &str,
        port: u16,
        timeout: Duration,
    ) -> Result<Box<dyn KafkaStream>, KafkaClientError> {
        if self.stalled.iter().any(|stalled| stalled == host) {
            tokio::time::sleep(timeout).await;
            return Err(KafkaClientError::Connection(
                "It did not answer in time.".to_string(),
            ));
        }
        self.connector.connect(host, port, timeout).await
    }
}

/// A partition, and the offset and text of each event handed on from it.
type Batch = (i32, Vec<(i64, String)>);

/// What the read handed on; it refuses all while `refuse` is set, and more batches than `room`.
#[derive(Default)]
struct Recording {
    batches: Mutex<Vec<Batch>>,
    offsets: Mutex<Vec<(String, i32, i64)>>,
    /// Each region's partition that let go of events, how many, and its first one now.
    lost: Mutex<Vec<(String, i32, i64, i64)>>,
    /// Each namespace's batches passed over, how many, and what is said of the first.
    skipped: Mutex<Vec<(String, u32, String)>>,
    refuse: Mutex<bool>,
    room: Mutex<Option<usize>>,
    /// How long each batch takes it, also one that it is at when this is changed.
    takes: Mutex<Duration>,
    /// How many came to it, whether it took them or not.
    came: AtomicUsize,
}

#[async_trait]
impl EventHubsDelivery for Recording {
    async fn deliver(&self, batch: EventHubBatch<'_>) -> Result<(), String> {
        self.came.fetch_add(1, Ordering::Relaxed);
        let began = Instant::now();
        while began.elapsed() < *self.takes.lock() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let taken = self.batches.lock().len();
        if *self.refuse.lock() || self.room.lock().is_some_and(|room| taken >= room) {
            return Err("the telemetry queue is full".to_string());
        }
        self.batches.lock().push((
            batch.partition,
            batch
                .records
                .iter()
                .map(|record| {
                    (
                        record.offset,
                        String::from_utf8_lossy(record.value.as_deref().unwrap_or_default())
                            .to_string(),
                    )
                })
                .collect(),
        ));
        Ok(())
    }

    async fn on_offset(&self, namespace: &str, partition: i32, offset: i64) {
        self.offsets
            .lock()
            .push((namespace.to_string(), partition, offset));
    }

    async fn on_lost(
        &self,
        namespace: &EventHubNamespace,
        partition: i32,
        events: i64,
        first: i64,
    ) {
        self.lost
            .lock()
            .push((namespace.region.clone(), partition, events, first));
    }

    fn on_skipped(&self, namespace: &str, batches: u32, first: &str) {
        self.skipped
            .lock()
            .push((namespace.to_string(), batches, first.to_string()));
    }
}

fn settings() -> Result<ConnectionSettings, AnyError> {
    Ok(ConnectionSettings {
        project_id: Uuid::new_v4(),
        connection_id: Uuid::parse_str(CONNECTION)?,
        provider: "azure".to_string(),
        config: json!({ "tenantId": "contoso.onmicrosoft.com", "clientId": "22222222-3333-4444-5555-666666666666" })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        secrets: json!({ "clientSecret": "s3cret" })
            .as_object()
            .cloned()
            .unwrap_or_default(),
    })
}

fn clouds(base: &str) -> Result<Clouds, AnyError> {
    Ok(Clouds::local(
        base,
        AwsKeys {
            access_key_id: "unused".to_string(),
            secret_access_key: "unused".to_string(),
            session_token: None,
        },
    )?)
}

fn broker(token: &'static str) -> Arc<Broker> {
    Arc::new(Broker {
        token,
        ..Broker::holding(BTreeMap::from([
            (
                0,
                (
                    0,
                    vec![
                        "{\"records\":[1]}",
                        "{\"records\":[2]}",
                        "{\"records\":[3]}",
                    ],
                ),
            ),
            (1, (5, vec!["{\"records\":[4]}"])),
        ]))
    })
}

fn namespace() -> EventHubNamespace {
    EventHubNamespace {
        name: NAMESPACE.to_string(),
        region: "eastus".to_string(),
        host: HOST.to_string(),
    }
}

fn namespace_in(region: &str) -> EventHubNamespace {
    let name = format!("oneuptime-8f3c2a1b-{region}");
    EventHubNamespace {
        region: region.to_string(),
        host: format!("{name}.servicebus.windows.net"),
        name,
    }
}

#[tokio::test]
async fn the_namespaces_are_the_connections_own_and_provisioned() -> TestResult {
    let (fake, base) = start_fake_azure().await?;
    let clouds = clouds(&base)?;
    let settings = settings()?;
    let connector = FakeConnector::to(broker(HUB_TOKEN));
    let stream = EventHubsStream {
        clouds: &clouds,
        settings: &settings,
        us_government: false,
        connector: &connector,
    };
    let namespaces = stream
        .list_namespaces(CONNECTION, SUBSCRIPTION)
        .await
        .map_err(|error| error.message)?;
    assert_eq!(
        namespaces,
        vec![
            EventHubNamespace {
                name: "oneuptime-8f3c2a1b-centralus".to_string(),
                region: "centralus".to_string(),
                host: "oneuptime-8f3c2a1b-centralus.servicebus.windows.net".to_string(),
            },
            namespace(),
        ]
    );
    // A subscription whose group is not made yet has none yet.
    let none = stream
        .list_namespaces(CONNECTION, "99999999-2222-3333-4444-555555555555")
        .await
        .map_err(|error| error.message)?;
    assert!(none.is_empty());
    assert!(fake
        .scopes
        .lock()
        .iter()
        .all(|scope| scope == "https://management.azure.com/.default"));
    Ok(())
}

#[tokio::test]
async fn a_read_takes_each_partition_from_where_it_was_read_to() -> TestResult {
    let (fake, base) = start_fake_azure().await?;
    let clouds = clouds(&base)?;
    let settings = settings()?;
    let broker = broker(HUB_TOKEN);
    let connector = FakeConnector::to(Arc::clone(&broker));
    let stream = EventHubsStream {
        clouds: &clouds,
        settings: &settings,
        us_government: false,
        connector: &connector,
    };
    let deadline = Instant::now() + Duration::from_secs(30);

    // The first read: every partition from its earliest event.
    let recording = Recording::default();
    let read = stream
        .read(
            &[namespace()],
            &StreamOffsets::new(),
            1 << 20,
            deadline,
            &recording,
        )
        .await;
    assert_eq!(read.events, 4);
    assert_eq!((read.read_on_after, read.namespaces[0].left), (None, None));
    assert_eq!(read.namespaces.len(), 1);
    assert_eq!(read.namespaces[0].problem, None);
    assert_eq!(
        read.offsets,
        BTreeMap::from([(NAMESPACE.to_string(), BTreeMap::from([(0, 3), (1, 6)]))])
    );
    let mut batches = recording.batches.lock().clone();
    batches.sort();
    assert_eq!(
        batches,
        vec![
            (
                0,
                vec![
                    (0, "{\"records\":[1]}".to_string()),
                    (1, "{\"records\":[2]}".to_string()),
                    (2, "{\"records\":[3]}".to_string()),
                ]
            ),
            (1, vec![(5, "{\"records\":[4]}".to_string())]),
        ]
    );
    let mut moved = recording.offsets.lock().clone();
    moved.sort();
    assert_eq!(
        moved,
        vec![(NAMESPACE.to_string(), 0, 3), (NAMESPACE.to_string(), 1, 6)]
    );
    assert!(recording.skipped.lock().is_empty());
    assert_eq!(*connector.dialed.lock(), vec![(HOST.to_string(), 9093)]);
    assert_eq!(*broker.tokens.lock(), vec![HUB_TOKEN.to_string()]);
    assert!(fake
        .scopes
        .lock()
        .contains(&format!("https://{HOST}/.default")));

    // The next: from the stored offsets, and from the earliest where one is not the partition's.
    let recording = Recording::default();
    let stored = BTreeMap::from([(NAMESPACE.to_string(), BTreeMap::from([(0, 2), (1, 99)]))]);
    let read = stream
        .read(&[namespace()], &stored, 1 << 20, deadline, &recording)
        .await;
    assert_eq!(read.events, 2);
    assert!(recording.lost.lock().is_empty());
    let mut batches = recording.batches.lock().clone();
    batches.sort();
    assert_eq!(
        batches,
        vec![
            (0, vec![(2, "{\"records\":[3]}".to_string())]),
            (1, vec![(5, "{\"records\":[4]}".to_string())]),
        ]
    );
    assert_eq!(
        read.offsets,
        BTreeMap::from([(NAMESPACE.to_string(), BTreeMap::from([(0, 3), (1, 6)]))])
    );

    // Read to the end: nothing more is handed on.
    let recording = Recording::default();
    let read = stream
        .read(&[namespace()], &read.offsets, 1 << 20, deadline, &recording)
        .await;
    assert_eq!((read.events, read.read_on_after), (0, None));
    assert!(recording.batches.lock().is_empty());
    Ok(())
}

/// Two event hubs that both hold more than a read takes: each read takes of both, the next one
/// can go on at once, and none of their events is handed on twice (#18736).
#[tokio::test]
async fn event_hubs_that_hold_more_than_a_read_takes_are_read_side_by_side() -> TestResult {
    let (_fake, base) = start_fake_azure().await?;
    let clouds = clouds(&base)?;
    let settings = settings()?;
    let slow = || {
        let events = [
            "{\"records\":[1]}",
            "{\"records\":[2]}",
            "{\"records\":[3]}",
            "{\"records\":[4]}",
            "{\"records\":[5]}",
        ];
        Arc::new(Broker {
            events_per_fetch: 1,
            ..Broker::holding(BTreeMap::from([(0, (0, events.to_vec()))]))
        })
    };
    let hubs = [namespace(), namespace_in("westus")];
    let mut connector = FakeConnector::to(slow());
    connector.others.insert(hubs[1].host.clone(), slow());
    let stream = EventHubsStream {
        clouds: &clouds,
        settings: &settings,
        us_government: false,
        connector: &connector,
    };
    let deadline = Instant::now() + Duration::from_secs(30);

    let recording = Recording::default();
    let mut offsets = StreamOffsets::new();
    let mut read_of_each = Vec::new();
    for _ in 0..3 {
        // An event has 15 bytes: two of them are past the most a read takes of an event hub.
        let read = stream.read(&hubs, &offsets, 20, deadline, &recording).await;
        let mut events: Vec<(String, usize)> = read
            .namespaces
            .iter()
            .map(|hub| (hub.namespace.region.clone(), hub.events))
            .collect();
        events.sort();
        read_of_each.push((events, read.read_on_after));
        let is_left = read.namespaces.iter().any(|hub| hub.left.is_some());
        assert_eq!(is_left, read.read_on_after.is_some());
        if let Some(left) = read.namespaces[0].left {
            assert_eq!(left.since_ms, Some(1_766_000_000_000));
        }
        offsets = read.offsets;
    }
    let of_both = |events: usize| {
        vec![
            ("eastus".to_string(), events),
            ("westus".to_string(), events),
        ]
    };
    assert_eq!(
        read_of_each,
        vec![
            (of_both(2), Some(Duration::ZERO)),
            (of_both(2), Some(Duration::ZERO)),
            (of_both(1), None),
        ]
    );
    let mut moved = recording.offsets.lock().clone();
    moved.sort();
    let mut to_the_end: Vec<(String, i32, i64)> = Vec::new();
    for hub in &hubs {
        to_the_end.extend((1..=5).map(|offset| (hub.name.clone(), 0, offset)));
    }
    assert_eq!(moved, to_the_end);
    Ok(())
}

/// Event hubs that take up a read's whole time do not keep the others from being read for ever:
/// the read says which it had no time for (#18736).
#[tokio::test]
async fn a_read_names_the_event_hubs_it_had_no_time_for() -> TestResult {
    let (_fake, base) = start_fake_azure().await?;
    let clouds = clouds(&base)?;
    let settings = settings()?;
    let regions = [
        "centralus",
        "eastus",
        "northeurope",
        "uksouth",
        "westeurope",
        "westus",
    ];
    let hubs = regions.map(namespace_in);
    let connector = FakeConnector::to(broker(HUB_TOKEN));
    let stalling = StallingConnector {
        connector: &connector,
        stalled: hubs[..4].iter().map(|hub| hub.host.clone()).collect(),
    };
    let stream = EventHubsStream {
        clouds: &clouds,
        settings: &settings,
        us_government: false,
        connector: &stalling,
    };
    let recording = Recording::default();
    let deadline = Instant::now() + Duration::from_secs(1);
    let read = stream
        .read(&hubs, &StreamOffsets::new(), 1 << 20, deadline, &recording)
        .await;
    assert_eq!((read.events, read.namespaces.len()), (0, 4));
    let unreachable = Some(EventHubsProblem::Unreachable);
    assert!(read.namespaces.iter().all(|hub| hub.problem == unreachable));
    let waiting = [hubs[4].name.clone(), hubs[5].name.clone()];
    assert_eq!(read.read_first, waiting);
    assert_eq!(read.read_on_after, Some(Duration::ZERO));

    // The next read, which begins with those, reads them while the others stand still again.
    let deadline = Instant::now() + Duration::from_secs(1);
    let in_turn = [&hubs[4..], &hubs[..4]].concat();
    let read = stream
        .read(&in_turn, &read.offsets, 1 << 20, deadline, &recording)
        .await;
    assert_eq!(read.events, 8);
    Ok(())
}

/// One fetch may have no room for every partition that holds events. Those it left out come next,
/// in the same read or in the one after it, and none waits until those before it are read to
/// their end.
#[tokio::test]
async fn partitions_a_fetch_had_no_room_for_come_next() -> TestResult {
    let (_fake, base) = start_fake_azure().await?;
    let clouds = clouds(&base)?;
    let settings = settings()?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let events = [
        "{\"records\":[1]}",
        "{\"records\":[2]}",
        "{\"records\":[3]}",
    ];
    // An event hub says that it brought nothing of them; what the reader itself did not come to
    // is not in the answer.
    for (region, names_the_others) in [("eastus", true), ("westus", false)] {
        let of_each = (0..3).map(|partition| (partition, (0, events.to_vec())));
        let connector = FakeConnector::to(Arc::new(Broker {
            events_per_fetch: 1,
            partitions_per_fetch: 1,
            names_the_others,
            ..Broker::holding(of_each.collect())
        }));
        let stream = EventHubsStream {
            clouds: &clouds,
            settings: &settings,
            us_government: false,
            connector: &connector,
        };
        let hub = [namespace_in(region)];
        let recording = Recording::default();
        let mut offsets = StreamOffsets::new();
        // An event has 15 bytes: two of them are past the most a read takes of an event hub.
        for _ in 0..5 {
            let read = stream.read(&hub, &offsets, 20, deadline, &recording).await;
            offsets = read.offsets;
        }
        let batches = recording.batches.lock();
        let read_of: Vec<i32> = batches.iter().map(|(partition, _)| *partition).collect();
        assert_eq!(read_of, [0, 1, 2, 0, 1, 2, 0, 1, 2], "{region}");
    }
    Ok(())
}

/// What an event hub let go of before it was read is told, and the rest is read (#18736).
#[tokio::test]
async fn events_an_event_hub_let_go_of_unread_are_told() -> TestResult {
    let (_fake, base) = start_fake_azure().await?;
    let clouds = clouds(&base)?;
    let settings = settings()?;
    let connector = FakeConnector::to(broker(HUB_TOKEN));
    let stream = EventHubsStream {
        clouds: &clouds,
        settings: &settings,
        us_government: false,
        connector: &connector,
    };
    let recording = Recording::default();
    let stored = BTreeMap::from([(NAMESPACE.to_string(), BTreeMap::from([(0, 3), (1, 2)]))]);
    let deadline = Instant::now() + Duration::from_secs(30);
    let read = stream
        .read(&[namespace()], &stored, 1 << 20, deadline, &recording)
        .await;
    assert_eq!(read.events, 1);
    assert_eq!(
        *recording.lost.lock(),
        vec![("eastus".to_string(), 1, 3, 5)]
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_token_is_no_access_and_events_not_taken_fail_the_read() -> TestResult {
    let (_fake, base) = start_fake_azure().await?;
    let clouds = clouds(&base)?;
    let settings = settings()?;
    let deadline = Instant::now() + Duration::from_secs(30);

    let refusing = FakeConnector::to(broker("another-token"));
    let stream = EventHubsStream {
        clouds: &clouds,
        settings: &settings,
        us_government: false,
        connector: &refusing,
    };
    let recording = Recording::default();
    let read = stream
        .read(
            &[namespace()],
            &StreamOffsets::new(),
            1 << 20,
            deadline,
            &recording,
        )
        .await;
    assert_eq!(read.events, 0);
    assert_eq!(read.namespaces[0].problem, Some(EventHubsProblem::NoAccess));
    assert_eq!(
        read.namespaces[0].message.as_deref(),
        Some("Invalid token.")
    );
    assert_eq!(
        read.offsets,
        BTreeMap::from([(NAMESPACE.to_string(), BTreeMap::new())])
    );

    let taking = FakeConnector::to(broker(HUB_TOKEN));
    let stream = EventHubsStream {
        clouds: &clouds,
        settings: &settings,
        us_government: false,
        connector: &taking,
    };
    let full = Recording::default();
    *full.refuse.lock() = true;
    let failed = stream
        .read(
            &[namespace()],
            &StreamOffsets::new(),
            1 << 20,
            deadline,
            &full,
        )
        .await
        .failed;
    assert_eq!(
        failed.map(|error| error.to_string()).as_deref(),
        Some("Events read could not be handed on: the telemetry queue is full")
    );
    assert!(full.offsets.lock().is_empty());
    Ok(())
}

/// A packed batch may hold very much more than a fetch asks for. Its events are handed on in
/// portions. Those before a portion that was not taken, or that there was no time for, are not
/// handed on again.
#[tokio::test]
async fn the_events_of_a_packed_batch_are_handed_on_in_portions() -> TestResult {
    let (_fake, base) = start_fake_azure().await?;
    let clouds = clouds(&base)?;
    let settings = settings()?;
    let broker = Arc::new(Broker::holding(BTreeMap::from([(0, (0, Vec::new()))])));
    let event = "0".repeat(400 * 1024);
    let packed = gzip(&records(&[event.as_str(); 5])?)?;
    let held = (framed(0, 1, 5, &packed)?, 5);
    broker.packed.lock().insert(0, held);
    let connector = FakeConnector::to(broker);
    let stream = EventHubsStream {
        clouds: &clouds,
        settings: &settings,
        us_government: false,
        connector: &connector,
    };
    let recording = Recording::default();

    // The first read's second portion is not taken. The next read begins with it, which takes all
    // the time there is, and the last one reads the rest.
    let mut reads = Vec::new();
    let mut offsets = StreamOffsets::new();
    let (second, no_time) = (Duration::from_secs(1), Duration::ZERO);
    for (room, time, takes) in [
        (Some(1), second * 30, no_time),
        (None, second, second),
        (None, second * 30, no_time),
    ] {
        *recording.room.lock() = room;
        *recording.takes.lock() = takes;
        let deadline = Instant::now() + time;
        let read = stream
            .read(&[namespace()], &offsets, 1 << 26, deadline, &recording)
            .await;
        reads.push((read.events, read.failed.is_some(), read.read_on_after));
        offsets = read.offsets;
    }
    let taken: Vec<Vec<i64>> = recording
        .batches
        .lock()
        .iter()
        .map(|(_, events)| events.iter().map(|(offset, _)| *offset).collect())
        .collect();
    assert_eq!(taken, [vec![0, 1], vec![2, 3], vec![4]]);
    assert_eq!(
        reads,
        [
            (2, true, None),
            (2, false, Some(Duration::ZERO)),
            (1, false, None)
        ]
    );
    let moved = recording.offsets.lock();
    let moved: Vec<i64> = moved.iter().map(|(_, _, offset)| *offset).collect();
    assert_eq!(moved, [2, 4, 5]);
    Ok(())
}

/// What the events of a portion take once they are decoded is many times their size, so that the
/// server takes only a few portions at a time, however many event hubs are read. A read that waits
/// for its place keeps no other job from the database, and when its time is over it leaves the
/// events to the next one.
#[tokio::test]
async fn a_few_portions_of_events_are_handed_on_at_a_time() -> TestResult {
    let (_fake, base) = start_fake_azure().await?;
    let clouds = clouds(&base)?;
    let settings = settings()?;
    let mut connector = FakeConnector::to(broker(HUB_TOKEN));
    let late_broker = broker(HUB_TOKEN);
    let others = BTreeMap::from([(HOST.to_string(), Arc::clone(&late_broker))]);
    connector.others = others;
    let stream = EventHubsStream {
        clouds: &clouds,
        settings: &settings,
        us_government: false,
        connector: &connector,
    };
    let second = Duration::from_secs(1);
    let none_read = StreamOffsets::new();

    // Three reads of four event hubs each, whose events are not taken for now.
    let hubs = ["centralus", "northeurope", "uksouth", "westus"].map(namespace_in);
    let slow = Recording::default();
    *slow.takes.lock() = second * 60;
    let deadline = Instant::now() + second * 60;
    let reads = (0..3).map(|_| stream.read(&hubs, &none_read, 1 << 20, deadline, &slow));

    // The read of a fifth one is the only job that may use the database.
    let fifth = [namespace()];
    let recording = Recording::default();
    let jobs = Arc::new(JobPlaces::new(1, &[]));
    let late = async {
        while slow.came.load(Ordering::Relaxed) < AT_ONCE {
            tokio::time::sleep(second / 100).await;
        }
        let until = Instant::now() + second * 2;
        let read = stream.read(&fifth, &none_read, 1 << 20, until, &recording);
        let read = jobs.take("Worker").await.hold_while(read);
        let another_job = async {
            while late_broker.fetches.load(Ordering::Relaxed) == 0 && Instant::now() < until {
                tokio::time::sleep(second / 100).await;
            }
            tokio::time::sleep(second / 5).await;
            drop(jobs.take("Worker").await);
            Instant::now()
        };
        let (read, began) = tokio::join!(read, another_job);
        assert_eq!((read.events, read.read_on_after), (0, Some(Duration::ZERO)));
        assert_eq!(read.read_first, [NAMESPACE]);
        assert!(began < until, "another job waited for the read to end");
        assert_eq!(slow.came.load(Ordering::Relaxed), AT_ONCE);
        *slow.takes.lock() = Duration::ZERO;
        read.offsets
    };
    let (reads, offsets) = tokio::join!(futures::future::join_all(reads), late);
    assert_eq!(reads.iter().map(|read| read.events).sum::<usize>(), 48);

    let deadline = Instant::now() + second * 30;
    let read = stream.read(&fifth, &offsets, 1 << 20, deadline, &recording);
    let read = read.await;
    assert_eq!((read.events, read.read_on_after), (4, None));
    assert_eq!(recording.batches.lock().len(), 2);
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The read of a connection, end to end (#14928, Node's `CloudStreamReader.readAzure`)
// ---------------------------------------------------------------------------------------

/// The subscription a reader test's event hubs are in: its group holds the one namespace.
const READ_SUBSCRIPTION: &str = "22222222-2222-3333-4444-555555555555";
const SECRET: &str = "event-hubs-test-secret";
const VM: &str = "/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-01";
const METRIC_EVENT: &str = r#"{"records":[{"resourceId":"/SUBSCRIPTIONS/11111111-2222-3333-4444-555555555555/RESOURCEGROUPS/WEB/PROVIDERS/MICROSOFT.COMPUTE/VIRTUALMACHINES/WEB-01","metricName":"Percentage CPU","timeGrain":"PT1M","time":"2026-12-18T10:00:00.0000000Z","count":1,"total":42.5,"average":42.5}]}"#;
const LOG_EVENT: &str = r#"{"records":[{"time":"2026-12-18T10:00:01Z","resourceId":"/subscriptions/11111111-2222-3333-4444-555555555555/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-01","category":"Administrative","operationName":"Microsoft.Compute/virtualMachines/restart/action","resultType":"Success","level":"Informational"}]}"#;

/// What the read handed the ingest; it refuses all while `refuse` is set, and what is more than
/// `room`.
#[derive(Debug, Default)]
struct RecordingIngest {
    metrics: Mutex<Vec<Value>>,
    logs: Mutex<Vec<Value>>,
    refuse: Mutex<bool>,
    room: Mutex<Option<usize>>,
}

impl RecordingIngest {
    /// How many metrics and logs it took.
    fn taken(&self) -> (usize, usize) {
        (self.metrics.lock().len(), self.logs.lock().len())
    }

    fn may_take(&self) -> Result<(), String> {
        let (metrics, logs) = self.taken();
        let is_full = self.room.lock().is_some_and(|room| metrics + logs >= room);
        if *self.refuse.lock() || is_full {
            return Err("the telemetry queue is full".to_string());
        }
        Ok(())
    }
}

#[async_trait]
impl TelemetryImporter for RecordingIngest {
    async fn import_metrics(
        &self,
        _project_id: Uuid,
        _source_id: &str,
        payload: &Value,
    ) -> Result<usize, String> {
        self.may_take()?;
        self.metrics.lock().push(payload.clone());
        Ok(1)
    }

    async fn import_logs(
        &self,
        _project_id: Uuid,
        _source_id: &str,
        payload: &Value,
    ) -> Result<usize, String> {
        self.may_take()?;
        self.logs.lock().push(payload.clone());
        Ok(1)
    }

    async fn admit(&self, _project_id: Uuid) -> Result<bool, String> {
        Ok(true)
    }
}

/// Admits a project while `admit` is set.
struct Admission {
    admit: Mutex<bool>,
}

#[async_trait]
impl StreamAdmission for Admission {
    async fn is_admitted(&self, _project_id: Uuid) -> Result<bool, String> {
        Ok(*self.admit.lock())
    }
}

struct World {
    pool: sqlx::PgPool,
    project_id: Uuid,
    clouds: Clouds,
    connector: FakeConnector,
    ingest: RecordingIngest,
    admission: Admission,
}

impl World {
    async fn read(&self) -> CloudStreamReadOutcome {
        self.read_through(&self.connector).await
    }

    async fn read_through(&self, connector: &dyn KafkaConnector) -> CloudStreamReadOutcome {
        self.read_with(connector, None).await
    }

    async fn read_with(
        &self,
        connector: &dyn KafkaConnector,
        mail: Option<&MailService>,
    ) -> CloudStreamReadOutcome {
        let deps = StreamReadDeps {
            cache: &ou_cache::LocalCacheBackend::new(100),
            mail,
            pool: &self.pool,
            clouds: &self.clouds,
            connector,
            importer: &self.ingest,
            admission: &self.admission,
            encryption_secret: SECRET,
            previous_encryption_secret: None,
        };
        reader::reset();
        read_azure(
            &deps,
            Uuid::parse_str(CONNECTION).unwrap_or_default(),
            chrono::Utc::now(),
        )
        .await
    }

    /// Makes somebody an owner of the project.
    async fn add_owner(&self) -> TestResult {
        let (user, team) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"WITH "person" AS (
                   INSERT INTO "User" ("_id", "email", "name", "slug", "version")
                   VALUES ($2, 'owner@example.com', 'Owner', $4, 1)
               ), "owners" AS (
                   INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version")
                   VALUES ($3, $1, 'Owners', $4, 1)
               ), "may" AS (
                   INSERT INTO "TeamPermission"
                   ("_id", "projectId", "teamId", "permission", "version")
                   VALUES (gen_random_uuid(), $1, $3, 'ProjectOwner', 1)
               )
               INSERT INTO "TeamMember"
               ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
               VALUES (gen_random_uuid(), $1, $3, $2, TRUE, 1)"#,
        )
        .bind(self.project_id)
        .bind(user)
        .bind(team)
        .bind(format!("owner-{}", user.simple()))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn stream(&self) -> Result<(Value, Value), AnyError> {
        let row: (Option<Value>, Option<Value>) = sqlx::query_as(
            r#"SELECT "streamState", "streamSummary" FROM "CloudConnection" WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(CONNECTION)?)
        .fetch_one(&self.pool)
        .await?;
        Ok((row.0.unwrap_or(Value::Null), row.1.unwrap_or(Value::Null)))
    }
}

async fn world(pool: sqlx::PgPool) -> Result<World, AnyError> {
    let (_fake, base) = start_fake_azure().await?;
    let project_id = Uuid::new_v4();
    let connection_id = Uuid::parse_str(CONNECTION)?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Streams', $2)"#,
    )
    .bind(project_id)
    .bind(format!("streams-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "streamKeyCreatedAt", "streamState", "pullState")
           VALUES ($1, 1, $2, 'Production Azure', 'azure', $3, $4, TRUE, now(), $5, $6)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(json!({ "tenantId": "contoso.onmicrosoft.com", "clientId": "22222222-3333-4444-5555-666666666666" }))
    .bind(ou_crypto::encrypt(&json!({ "clientSecret": "s3cret" }).to_string(), SECRET))
    .bind(json!({ "hostSubscriptionId": READ_SUBSCRIPTION, "offsets": {} }))
    .bind(json!({ "azureMetricDefinitions": { "Microsoft.Compute/virtualMachines": { "metrics": [
        { "name": "Percentage CPU", "aggregation": "Average", "unit": "Percent", "grain": "PT1M" }
    ]}}}))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("projectId", "name", "slug", "resourceIdentifier",
               "cloudResourceKind", "cloudProvider", "cloudResourceType", "providerResourceId",
               "telemetryAttributes", "cloudRegion", "cloudAccountId", "cloudResourceGroup",
               "cloudConnectionId", "version")
           VALUES ($1, 'web-01', 'web-01', 'azure:web-01', 'resource', 'azure',
               'Microsoft.Compute/virtualMachines', $2, $3, 'westeurope',
               '11111111-2222-3333-4444-555555555555', 'web', $4, 1)"#,
    )
    .bind(project_id)
    .bind(VM)
    .bind(json!({ "azuremonitor.resource_id": VM }))
    .bind(connection_id)
    .execute(&pool)
    .await?;
    Ok(World {
        pool,
        project_id,
        clouds: clouds(&base)?,
        connector: FakeConnector::to(Arc::new(Broker::holding(BTreeMap::from([
            (0, (0, vec![METRIC_EVENT, LOG_EVENT])),
            (1, (0, vec![])),
        ])))),
        ingest: RecordingIngest::default(),
        admission: Admission {
            admit: Mutex::new(true),
        },
    })
}

fn attribute<'a>(attributes: &'a Value, key: &str) -> Option<&'a Value> {
    attributes
        .as_array()?
        .iter()
        .find(|attribute| attribute["key"] == key)
        .map(|attribute| &attribute["value"])
}

#[tokio::test]
async fn a_read_ingests_the_connections_events_and_keeps_where_it_got_to() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;

    let outcome = w.read().await;
    assert_eq!(
        outcome,
        CloudStreamReadOutcome {
            status: StreamReadStatus::Read,
            events: 2,
            reason: None,
            read_on_after: None,
        }
    );
    // The metric is the read's own series, on the connection's telemetry service.
    let metrics = w.ingest.metrics.lock().clone();
    assert_eq!(metrics.len(), 1);
    let resource = &metrics[0]["resourceMetrics"][0];
    let metric = &resource["scopeMetrics"][0]["metrics"][0];
    assert_eq!(metric["name"], "azure_percentage_cpu_average");
    assert_eq!(metric["gauge"]["dataPoints"][0]["asDouble"], 42.5);
    assert_eq!(
        attribute(
            &resource["resource"]["attributes"],
            "oneuptime.cloud.connection.id"
        ),
        Some(&json!({ "stringValue": CONNECTION }))
    );
    assert!(
        attribute(&resource["resource"]["attributes"], "service.name")
            .and_then(|value| value["stringValue"].as_str())
            .is_some_and(|name| !name.is_empty())
    );
    // The log is filed under the resource the reads hold, its record kept whole.
    let logs = w.ingest.logs.lock().clone();
    assert_eq!(logs.len(), 1);
    let log = &logs[0]["resourceLogs"][0];
    assert_eq!(
        attribute(&log["resource"]["attributes"], "cloud.resource_id"),
        Some(&json!({ "stringValue": VM }))
    );
    assert!(log["scopeLogs"][0]["logRecords"][0]["body"]["stringValue"]
        .as_str()
        .is_some_and(|body| body.contains("\"Administrative\"")));

    // Where it got to is kept, and the connection says what came from where.
    let (state, summary) = w.stream().await?;
    assert_eq!(
        state,
        json!({ "hostSubscriptionId": READ_SUBSCRIPTION, "offsets": { NAMESPACE: { "0": 2, "1": 0 } } })
    );
    assert!(summary["lastDeliveryAt"].is_string(), "{summary}");
    assert!(summary["lastReadAt"].is_string(), "{summary}");
    assert_eq!(
        summary["metricSources"][0]["region"], "westeurope",
        "{summary}"
    );
    assert_eq!(
        summary["logSources"][0]["logGroups"],
        json!(["Administrative"]),
        "{summary}"
    );

    // The next read carries on from there: nothing is ingested twice.
    let outcome = w.read().await;
    assert_eq!(
        (outcome.status, outcome.events),
        (StreamReadStatus::Read, 0)
    );
    assert_eq!(w.ingest.metrics.lock().len(), 1);
    Ok(())
}

/// The machines that went before it do not keep an event from the machine it is about (#17561).
#[tokio::test]
async fn an_event_finds_its_resource_however_many_went_before_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let connection = Uuid::parse_str(CONNECTION)?;
    many_cloud_resources::add(&w.pool, connection, SUBSCRIPTION, 10_000, true).await?;
    assert_eq!(w.read().await.status, StreamReadStatus::Read);
    // Its Region and its id as the reads hold them: the event says neither.
    let (_, summary) = w.stream().await?;
    assert_eq!(
        summary["metricSources"][0]["region"], "westeurope",
        "{summary}"
    );
    let metrics = w.ingest.metrics.lock().clone();
    assert!(metrics[0].to_string().contains(VM), "{metrics:?}");
    Ok(())
}

/// Gzip data may be several streams, one after another; the event hubs' reader takes them as one,
/// goes on behind a batch it cannot read, and the server's log says so (#18816).
#[tokio::test]
async fn a_batch_in_several_gzip_streams_is_read_and_one_passed_over_is_logged() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let (gzipped, snappy) = (1, 2);
    let events = records(&[METRIC_EVENT, LOG_EVENT])?;
    let (start, end) = events.split_at(events.len() / 2);
    let streams = [gzip(start)?, gzip(end)?].concat();
    let batches = [
        framed(0, gzipped, 2, &streams)?,
        framed(2, snappy, 1, &events)?,
        framed(3, snappy, 1, &events)?,
        batch(4, &[LOG_EVENT])?,
    ];
    let held = (batches.concat(), 5);
    w.connector.broker.packed.lock().insert(0, held);

    let code = "ou_domain_core::cloud_streams";
    let (outcome, lines) = logged_while(code, w.read()).await?;
    assert_eq!(
        (outcome.status, outcome.events),
        (StreamReadStatus::Read, 3)
    );
    assert_eq!(w.ingest.metrics.lock().len(), 1);
    let (state, summary) = w.stream().await?;
    assert_eq!(state["offsets"], json!({ NAMESPACE: { "0": 5, "1": 0 } }));
    assert!(summary["lastRefusal"].is_null(), "{summary}");
    let told: Vec<&String> = lines
        .iter()
        .filter(|line| line.contains("passed over"))
        .collect();
    let says = format!("Cloud stream: batches of events in {NAMESPACE} could not be read and were passed over: 2. The first, at offset 2 of partition 0, is packed in a way that OneUptime does not read.");
    assert_eq!(told.len(), 1, "{lines:#?}");
    assert!(told[0].contains(&says), "{}", told[0]);
    assert!(told[0].contains(CONNECTION), "{}", told[0]);

    // A read that fails, as the events behind such a batch are not taken, says so too.
    let held = BTreeMap::from([
        (0, (framed(5, snappy, 1, &events)?, 6)),
        (1, (batch(0, &[LOG_EVENT])?, 1)),
    ]);
    *w.connector.broker.packed.lock() = held;
    *w.ingest.refuse.lock() = true;
    let (outcome, lines) = logged_while(code, w.read()).await?;
    assert_eq!(outcome.status, StreamReadStatus::Failed);
    let says = "passed over: 1. The first, at offset 5 of partition 0, ";
    assert!(lines.iter().any(|line| line.contains(says)), "{lines:#?}");
    Ok(())
}

#[tokio::test]
async fn a_refused_project_or_ingest_moves_no_offset() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;

    // A project that may not take telemetry is not read, and the connection says why.
    *w.admission.admit.lock() = false;
    let outcome = w.read().await;
    assert_eq!(outcome.status, StreamReadStatus::Skipped);
    let (state, summary) = w.stream().await?;
    assert_eq!(summary["lastRefusal"]["reason"], "not-allowed", "{summary}");
    assert_eq!(state["offsets"], json!({}));
    assert!(w.connector.dialed.lock().is_empty());

    // Events the ingest could not take are read again: their offset stays.
    *w.admission.admit.lock() = true;
    *w.ingest.refuse.lock() = true;
    let outcome = w.read().await;
    assert_eq!(
        (outcome.status, outcome.reason),
        (StreamReadStatus::Failed, Some("queue"))
    );
    let (state, _) = w.stream().await?;
    assert_eq!(state["offsets"], json!({}));

    *w.ingest.refuse.lock() = false;
    let outcome = w.read().await;
    assert_eq!(
        (outcome.status, outcome.events),
        (StreamReadStatus::Read, 2)
    );
    Ok(())
}

/// OneUptime's own metrics hold each delivery as they hold a request, one the ingest could not
/// take as an error, with the size of its events (#19306).
#[tokio::test]
async fn each_delivery_is_counted_among_the_requests_taken_in() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    *w.ingest.refuse.lock() = true;
    w.read().await;
    *w.ingest.refuse.lock() = false;
    w.read().await;

    let signal = ("telemetry.signal", "logs");
    let surface = ("telemetry.surface", "azure-event-hubs");
    for outcome in ["accepted", "error"] {
        let answered = [signal, surface, ("outcome", outcome)];
        let count = telemetry_ingest::REQUEST_COUNT.sum_of(&answered);
        assert_eq!(count, 1.0, "{outcome}");
        let timed = telemetry_ingest::REQUEST_DURATION.count_of(&answered);
        assert_eq!(timed, 1, "{outcome}");
    }
    let events = METRIC_EVENT.len() + LOG_EVENT.len();
    let bytes = telemetry_ingest::BYTES.sum_of(&[signal, surface]);
    assert_eq!(bytes, 2.0 * events as f64);
    Ok(())
}

/// An ingest that takes the first events of a read and no more: the next read takes the rest,
/// also when the server's cache kept nothing (#18679).
#[tokio::test]
async fn what_was_taken_before_the_ingest_was_full_is_not_read_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut w = world(pool).await?;
    w.connector.broker = Arc::new(Broker::holding(BTreeMap::from([
        (0, (0, vec![METRIC_EVENT, LOG_EVENT])),
        (1, (0, vec![LOG_EVENT])),
    ])));

    *w.ingest.room.lock() = Some(2);
    let outcome = w.read().await;
    assert_eq!(
        (outcome.status, outcome.reason),
        (StreamReadStatus::Failed, Some("queue"))
    );
    assert_eq!(w.ingest.taken(), (1, 1));
    let (state, _) = w.stream().await?;
    assert_eq!(state["offsets"], json!({ NAMESPACE: { "0": 2 } }));

    *w.ingest.room.lock() = None;
    let outcome = w.read().await;
    assert_eq!(
        (outcome.status, outcome.events),
        (StreamReadStatus::Read, 1)
    );
    assert_eq!(w.ingest.taken(), (1, 2));
    Ok(())
}

/// A connection whose event hub let go of events before they were read says so with its region,
/// counts them once, and its project's owner is emailed once (#18736).
#[tokio::test]
async fn events_that_were_lost_are_said_on_the_connection_and_told_its_owner() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut w = world(pool).await?;
    w.add_owner().await?;
    let (outbox, mail) = mail_kept(&w.pool).await?;
    w.connector.broker = Arc::new(Broker::holding(BTreeMap::from([(
        0,
        (5, vec![METRIC_EVENT]),
    )])));
    sqlx::query(r#"UPDATE "CloudConnection" SET "streamState" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::parse_str(CONNECTION)?)
        .bind(json!({ "hostSubscriptionId": READ_SUBSCRIPTION, "offsets": { NAMESPACE: { "0": 2 } } }))
        .execute(&w.pool)
        .await?;

    for events in [1, 0] {
        let outcome = w.read_with(&w.connector, Some(&mail)).await;
        assert_eq!(
            (outcome.status, outcome.events),
            (StreamReadStatus::Read, events)
        );
        let (state, summary) = w.stream().await?;
        assert_eq!(state["offsets"], json!({ NAMESPACE: { "0": 6 } }));
        let lost = &summary["lost"];
        assert_eq!(lost.as_array().map(Vec::len), Some(1), "{summary}");
        assert_eq!(
            (&lost[0]["region"], &lost[0]["events"]),
            (&json!("eastus"), &json!(3))
        );
        assert!(lost[0]["lastAt"].is_string(), "{summary}");
        assert!(summary["behind"].is_null(), "{summary}");
    }
    let sent = outbox.0.lock().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, "owner@example.com");
    assert_eq!(
        sent[0].subject,
        "Production Azure: events of its Azure stream were lost"
    );
    assert!(sent[0].html.contains("<strong>eastus</strong>: 3 events"));
    Ok(())
}

/// A connection whose event hub gives its events more slowly than they are to be read says since
/// when they wait, and its project's owner is emailed before they are lost; once they are read it
/// says so no more (#18736).
#[tokio::test]
async fn a_stream_that_is_behind_is_said_on_the_connection_and_told_its_owner() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut w = world(pool).await?;
    w.add_owner().await?;
    let (outbox, mail) = mail_kept(&w.pool).await?;
    let held = || Broker::holding(BTreeMap::from([(0, (0, vec![METRIC_EVENT, LOG_EVENT]))]));
    w.connector.broker = Arc::new(Broker {
        events_per_fetch: 1,
        throttle_ms: 60_000,
        ..held()
    });

    let outcome = w.read_with(&w.connector, Some(&mail)).await;
    assert_eq!(
        outcome,
        CloudStreamReadOutcome {
            status: StreamReadStatus::Read,
            events: 1,
            reason: None,
            read_on_after: Some(Duration::from_secs(60)),
        }
    );
    let (_, summary) = w.stream().await?;
    assert_eq!(
        summary["behind"],
        json!([{ "region": "eastus", "since": "2025-12-17T19:33:20.000Z" }])
    );
    assert!(summary["lost"].is_null(), "{summary}");

    w.connector.broker = Arc::new(held());
    let outcome = w.read_with(&w.connector, Some(&mail)).await;
    assert_eq!((outcome.events, outcome.read_on_after), (1, None));
    let (_, summary) = w.stream().await?;
    assert!(summary["behind"].is_null(), "{summary}");
    assert_eq!(w.ingest.taken(), (1, 1));

    let sent = outbox.0.lock().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].subject,
        "Production Azure: events of its Azure stream will be lost soon"
    );
    assert!(sent[0].html.contains("keeps its events for 24 hours"));
    Ok(())
}

/// From the time on that a region is said to be far behind, the connection's own reads write what
/// is measured there. The stream leaves that out, and writes what was measured before and after
/// (#19255).
#[tokio::test]
async fn what_is_measured_while_a_region_is_far_behind_is_left_to_the_reads() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut w = world(pool).await?;
    sqlx::query(r#"UPDATE "CloudResource" SET "cloudRegion" = 'eastus'"#)
        .execute(&w.pool)
        .await?;
    let measured = |at: chrono::DateTime<chrono::Utc>, value: f64| -> &'static str {
        let at = at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        // The value first: a time can hold "42.5" as well, half a second past the 42nd.
        let event = METRIC_EVENT.replace("42.5", &value.to_string());
        event.replace("2026-12-18T10:00:00.0000000Z", &at).leak()
    };
    let time_of = |said: &Value| {
        let at = said.as_str().unwrap_or_default();
        at.parse::<chrono::DateTime<chrono::Utc>>()
    };
    let holds =
        |events: &[&'static str]| Broker::holding(BTreeMap::from([(0, (0, events.to_vec()))]));
    let mut events = vec![METRIC_EVENT, LOG_EVENT];
    w.connector.broker = Arc::new(Broker {
        events_per_fetch: 1,
        throttle_ms: 60_000,
        ..holds(&events)
    });
    assert_eq!(w.read().await.events, 1);
    let (_, summary) = w.stream().await?;
    let own_reads = &summary["ownReads"];
    assert_eq!(own_reads.as_array().map(Vec::len), Some(1), "{summary}");
    assert_eq!(own_reads[0]["region"], "eastus", "{summary}");
    assert!(own_reads[0]["until"].is_null(), "{summary}");
    let from = time_of(&own_reads[0]["from"])?;

    let minute = chrono::TimeDelta::minutes(1);
    events.extend([
        measured(from - minute, 1.0),
        measured(from, 2.0),
        measured(from + minute, 3.0),
    ]);
    w.connector.broker = Arc::new(holds(&events));
    assert_eq!(w.read().await.events, 4);
    let (_, summary) = w.stream().await?;
    let until = time_of(&summary["ownReads"][0]["until"])?;

    // The event hub was read to its end.
    let before = until - chrono::TimeDelta::milliseconds(1);
    events.extend([measured(before, 4.0), measured(until, 5.0)]);
    w.connector.broker = Arc::new(holds(&events));
    assert_eq!(w.read().await.events, 2);
    let mut written = Vec::new();
    for payload in w.ingest.metrics.lock().iter() {
        let metric = &payload["resourceMetrics"][0]["scopeMetrics"][0]["metrics"][0];
        let points = metric["gauge"]["dataPoints"].as_array();
        written.extend(
            points
                .into_iter()
                .flatten()
                .map(|point| point["asDouble"].clone()),
        );
    }
    assert_eq!(written, [json!(42.5), json!(1.0), json!(5.0)]);
    Ok(())
}

/// While a read of a connection waits or runs, no other one of it is queued, whatever the minute
/// (#18679).
#[tokio::test]
async fn one_read_of_a_connection_is_queued_at_a_time() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "streamKeyCreatedAt")
           SELECT $1, 1, "projectId", 'Staging Azure', "provider", "config", "secrets", TRUE, now()
           FROM "CloudConnection" WHERE "_id" = $2"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::parse_str(CONNECTION)?)
    .execute(&w.pool)
    .await?;
    let queue = PgJobQueue::new(w.pool.clone());
    let next_job = || queue.claim_next(WORKER_QUEUE_NAME, "worker-1", Duration::from_secs(60));
    let connection_of = |job: &ClaimedJob| job.payload["data"]["connectionId"].clone();

    // Two minutes go by before a worker takes any.
    assert_eq!(enqueue_due_azure_event_hubs(&w.pool).await?, 2);
    assert_eq!(enqueue_due_azure_event_hubs(&w.pool).await?, 0);
    let first = next_job().await?.ok_or("no read waits")?;
    let second = next_job().await?.ok_or("only one read waits")?;
    assert_ne!(connection_of(&first), connection_of(&second));
    assert!(next_job().await?.is_none());

    // Both run on into the third minute; by the fourth one of them has ended.
    assert_eq!(enqueue_due_azure_event_hubs(&w.pool).await?, 0);
    assert!(queue.ack(first.id, "worker-1").await?);
    assert_eq!(enqueue_due_azure_event_hubs(&w.pool).await?, 1);
    let next = next_job().await?.ok_or("the next read does not wait")?;
    assert_eq!(connection_of(&next), connection_of(&first));
    Ok(())
}

/// Two reads of a connection that are at it all the same ingest each event once (#18679): the
/// second reads nothing while the first goes on, and the first, which stood still until its lock
/// lapsed, ingests nothing of what the next one read.
#[tokio::test]
async fn two_reads_of_a_connection_ingest_each_event_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let held = HeldConnector::new(&w.connector);
    let others = async {
        held.arrived.notified().await;
        let second = w.read().await;
        assert_eq!(
            (second.status, second.reason),
            (StreamReadStatus::Skipped, Some("another read goes on"))
        );
        let lapsed = sqlx::query(
            r#"UPDATE "ou_cron_leases" SET "lease_expires_at" = NOW() - INTERVAL '1 second'
               WHERE "job_name" = $1"#,
        )
        .bind(format!("CloudStream:ReadEventHubs:{CONNECTION}"))
        .execute(&w.pool)
        .await?;
        assert_eq!(lapsed.rows_affected(), 1);
        let third = w.read().await;
        assert_eq!((third.status, third.events), (StreamReadStatus::Read, 2));
        held.go_on.notify_one();
        Ok::<(), AnyError>(())
    };
    let (first, others) = tokio::join!(w.read_through(&held), others);
    others?;
    assert_eq!(
        (first.status, first.reason),
        (StreamReadStatus::Failed, Some("overtaken"))
    );
    assert_eq!(w.ingest.taken(), (1, 1));
    let (state, _) = w.stream().await?;
    assert_eq!(state["offsets"], json!({ NAMESPACE: { "0": 2, "1": 0 } }));

    // Nobody holds the lock now.
    let next = w.read().await;
    assert_eq!((next.status, next.events), (StreamReadStatus::Read, 0));
    Ok(())
}

/// A read that is cut off, as one that takes too long is, gives its lock back (#18679).
#[tokio::test]
async fn a_read_that_is_cut_off_does_not_hold_up_the_next_one() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let held = HeldConnector::new(&w.connector);
    tokio::select! {
        outcome = w.read_through(&held) => {
            return Err(format!("the read did not stand still: {outcome:?}").into())
        }
        () = held.arrived.notified() => {}
    }
    let mut next = w.read().await;
    for _ in 0..100 {
        if next.status != StreamReadStatus::Skipped {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        next = w.read().await;
    }
    assert_eq!((next.status, next.events), (StreamReadStatus::Read, 2));
    Ok(())
}

#[tokio::test]
async fn reader_cache_offsets_skips_and_problem_branches_work_on_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let cache = ou_cache::LocalCacheBackend::new(1024);

    assert_eq!(StreamReadStatus::Skipped.as_str(), "skipped");
    assert_eq!(StreamReadStatus::Read.as_str(), "read");
    assert_eq!(StreamReadStatus::Failed.as_str(), "failed");

    let deps = StreamReadDeps {
        pool: &w.pool,
        clouds: &w.clouds,
        connector: &w.connector,
        importer: &w.ingest,
        admission: &w.admission,
        cache: &cache,
        mail: None,
        encryption_secret: SECRET,
        previous_encryption_secret: None,
    };

    // 1. Missing connection -> Skipped ("not streaming")
    let missing = read_azure(&deps, Uuid::new_v4(), chrono::Utc::now()).await;
    assert_eq!(missing.status, StreamReadStatus::Skipped);

    // 2. Read with cache populated writes offsets to cache + reuses namespace/resource caches on 2nd read
    reader::reset();
    let cid = Uuid::parse_str(CONNECTION)?;
    let first = read_azure(&deps, cid, chrono::Utc::now()).await;
    assert_eq!((first.status, first.events), (StreamReadStatus::Read, 2));
    // Re-read without reset exercises kept() namespace & resource cache hit + with_cached_offsets
    let second = read_azure(&deps, cid, chrono::Utc::now()).await;
    assert_eq!((second.status, second.events), (StreamReadStatus::Read, 0));

    // 3. No hostSubscriptionId in streamState -> Skipped ("no event hubs' subscription")
    sqlx::query(r#"UPDATE "CloudConnection" SET "streamState" = '{}'::jsonb WHERE "_id" = $1"#)
        .bind(cid)
        .execute(&w.pool)
        .await?;
    let no_sub = read_azure(&deps, cid, chrono::Utc::now()).await;
    assert_eq!(
        (no_sub.status, no_sub.reason),
        (
            StreamReadStatus::Skipped,
            Some("no event hubs' subscription")
        )
    );

    // 4. Disabled connection -> Skipped ("not streaming")
    sqlx::query(r#"UPDATE "CloudConnection" SET "isEnabled" = false WHERE "_id" = $1"#)
        .bind(cid)
        .execute(&w.pool)
        .await?;
    let disabled = read_azure(&deps, cid, chrono::Utc::now()).await;
    assert_eq!(
        (disabled.status, disabled.reason),
        (StreamReadStatus::Skipped, Some("not streaming"))
    );
    Ok(())
}
