//! Tests of reading an Azure connection's event hubs (#14928, Node's `AzureEventHubsStream`),
//! against a fake Microsoft Entra ID and Resource Manager and a fake Event Hubs broker:
//! - the namespaces are the connection's own, provisioned, from its stream's resource group,
//!   and none while that group is not made;
//! - a first read takes each partition from its earliest event, signed in with a token for the
//!   namespace itself, and hands each fetch's events on before its offset moves;
//! - a later read carries on from the stored offsets, and from the earliest again where an
//!   offset is no longer the partition's;
//! - a refused token is no access, said on the namespace; events the caller could not take fail
//!   the read, and their partition's offset stays.

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_streams::azure::StreamOffsets;
use ou_domain_core::cloud_streams::event_hubs::{
    EventHubBatch, EventHubNamespace, EventHubsDelivery, EventHubsProblem, EventHubsStream,
    KafkaConnector, KafkaStream,
};
use ou_domain_core::cloud_streams::kafka_client::KafkaClientError;
use ou_domain_core::cloud_streams::kafka_protocol::{crc32c, KafkaReader, KafkaWriter};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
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
    /// The token it takes.
    token: &'static str,
    /// The tokens it was signed in with.
    tokens: Mutex<Vec<String>>,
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

/// A v2 batch of `values` from `base_offset`.
fn batch(base_offset: i64, values: &[&str]) -> Result<Vec<u8>, AnyError> {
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
    let mut checked = KafkaWriter::new();
    checked
        .int16(0)
        .int32(i32::try_from(values.len())? - 1)
        .int64(1_766_000_000_000)
        .int64(1_766_000_000_000)
        .int64(-1)
        .int16(-1)
        .int32(-1)
        .int32(i32::try_from(values.len())?)
        .raw(&records);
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
    fn latest(&self, partition: i32) -> i64 {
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
                let count = request.array_count(100)?.unwrap_or(0);
                out.int32(0)
                    .array_count(1)?
                    .string(Some(&topic))?
                    .array_count(count)?;
                for _ in 0..count {
                    let partition = request.int32()?;
                    let offset = request.int64()?;
                    request.int32()?;
                    let (first, events) = self
                        .partitions
                        .get(&partition)
                        .cloned()
                        .unwrap_or((0, Vec::new()));
                    let skip = usize::try_from(offset - first).unwrap_or(0);
                    let values: Vec<&str> = events.iter().skip(skip).copied().collect();
                    let records = if values.is_empty() {
                        Vec::new()
                    } else {
                        batch(offset, &values)?
                    };
                    out.int32(partition)
                        .int16(0)
                        .int64(self.latest(partition))
                        .int64(self.latest(partition))
                        .array_count(0)?
                        .bytes(Some(&records))?;
                }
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
    dialed: Mutex<Vec<(String, u16)>>,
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
        tokio::spawn(serve(server, Arc::clone(&self.broker)));
        Ok(Box::new(client))
    }
}

/// A partition, and the offset and text of each event handed on from it.
type Batch = (i32, Vec<(i64, String)>);

/// What the read handed on; it refuses all while `refuse` is set.
#[derive(Default)]
struct Recording {
    batches: Mutex<Vec<Batch>>,
    offsets: Mutex<Vec<(String, i32, i64)>>,
    refuse: Mutex<bool>,
}

#[async_trait]
impl EventHubsDelivery for Recording {
    async fn deliver(&self, batch: EventHubBatch<'_>) -> Result<(), String> {
        if *self.refuse.lock() {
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
        partitions: BTreeMap::from([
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
        ]),
        token,
        tokens: Mutex::new(Vec::new()),
    })
}

fn namespace() -> EventHubNamespace {
    EventHubNamespace {
        name: NAMESPACE.to_string(),
        region: "eastus".to_string(),
        host: HOST.to_string(),
    }
}

#[tokio::test]
async fn the_namespaces_are_the_connections_own_and_provisioned() -> TestResult {
    let (fake, base) = start_fake_azure().await?;
    let clouds = clouds(&base)?;
    let settings = settings()?;
    let connector = FakeConnector {
        broker: broker(HUB_TOKEN),
        dialed: Mutex::new(Vec::new()),
    };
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
    let connector = FakeConnector {
        broker: Arc::clone(&broker),
        dialed: Mutex::new(Vec::new()),
    };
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
        .await?;
    assert_eq!(read.events, 4);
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
        .await?;
    assert_eq!(read.events, 2);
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
        .await?;
    assert_eq!((read.events, read.is_budget_spent), (0, false));
    assert!(recording.batches.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_refused_token_is_no_access_and_events_not_taken_fail_the_read() -> TestResult {
    let (_fake, base) = start_fake_azure().await?;
    let clouds = clouds(&base)?;
    let settings = settings()?;
    let deadline = Instant::now() + Duration::from_secs(30);

    let refusing = FakeConnector {
        broker: broker("another-token"),
        dialed: Mutex::new(Vec::new()),
    };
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
        .await?;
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

    let taking = FakeConnector {
        broker: broker(HUB_TOKEN),
        dialed: Mutex::new(Vec::new()),
    };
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
        .await;
    assert_eq!(
        failed
            .map(|read| read.events)
            .map_err(|error| error.to_string()),
        Err("Events read could not be handed on: the telemetry queue is full".to_string())
    );
    assert!(full.offsets.lock().is_empty());
    Ok(())
}
