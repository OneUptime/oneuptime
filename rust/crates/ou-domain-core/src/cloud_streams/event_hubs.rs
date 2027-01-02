//! Reading an Azure connection's event hubs (Node's `Azure/AzureEventHubsStream.ts`, #14928).
//!
//! The streaming command puts an Event Hubs namespace in each region the subscriptions have
//! resources in, in one resource group of the first subscription, and gives the connection's
//! own app Azure Event Hubs Data Receiver on that group. OneUptime reads them:
//!
//! 1. the namespaces, from Resource Manager: those of the group the command names after the
//!    connection, whose names are this connection's (`oneuptime-<8 hex>-<region>`),
//!    provisioned - a group not made yet is no namespace yet;
//! 2. each one over its Kafka endpoint (`<namespace>.servicebus.windows.net`, port 9093, TLS,
//!    the address checked by the egress guard), signed in with an Entra token for that
//!    namespace (SASL OAUTHBEARER): the event hub's partitions, their earliest and latest
//!    offsets, then their events from where the last read stopped - from the earliest the
//!    first time, and from the earliest again when the event hub no longer holds where it
//!    stopped;
//! 3. each fetch's events handed on ([`EventHubsDelivery`]) - decoded and queued by the
//!    caller - before the partition's offset moves past them, so what was not queued is read
//!    again.
//!
//! A few namespaces are read at once, and each gets its share of the read's time, so a busy
//! region keeps no other one waiting for ever. Nor does a partition: each one of an event hub that
//! holds events is read before any is read again, also over several reads. What is left when the
//! time is over, or once `max_bytes` of an event hub were read, waits for the next read, and Event
//! Hubs keeps it for as long as it is told to ([`EventHubsStream::retention`]). A namespace that
//! asks to be read more slowly is waited for. What an event hub let go of before it was read is
//! told ([`EventHubsDelivery::on_lost`]). An answer is at most
//! [`CLOUD_STREAM_EVENT_HUB_MAX_FETCH_BYTES`] and a little more, what its packed batches come to
//! has a limit too ([`super::kafka_protocol::MAX_DECOMPRESSED_FETCH_BYTES`]), and so has how many
//! portions of events are handed on at a time ([`AZURE_EVENT_HUBS_PORTIONS_AT_ONCE`]). An event
//! past [`CLOUD_STREAM_EVENT_HUB_MAX_EVENT_BYTES`] is left out. A batch whose events cannot be read
//! is passed over, which is told too ([`EventHubsDelivery::on_skipped`]). Trouble is said per
//! namespace:
//! [`EventHubsProblem::NoAccess`] when the token or the role is refused (Azure can take
//! minutes to put a new role in force), [`EventHubsProblem::Unreachable`] when the namespace
//! could not be reached or answered something else.

use super::azure::{
    azure_cloud_stream_names, azure_event_hubs_host, read_azure_cloud_stream_namespace_region,
    StreamOffsets, AZURE_CLOUD_STREAM_EVENT_HUB, AZURE_CLOUD_STREAM_MAX_NAMESPACES,
    AZURE_CLOUD_STREAM_MAX_PARTITIONS, AZURE_EVENT_HUBS_KAFKA_PORT,
    CLOUD_STREAM_EVENT_HUB_MAX_EVENT_BYTES, CLOUD_STREAM_EVENT_HUB_MAX_FETCH_BYTES,
};
use super::kafka_client::{KafkaClient, KafkaClientError};
use super::kafka_protocol::{
    FetchPartitionRequest, KafkaFetchedPartition, KafkaRecord, EARLIEST_OFFSET, KAFKA_ERROR_NONE,
    KAFKA_ERROR_OFFSET_OUT_OF_RANGE, KAFKA_ERROR_TOPIC_AUTHORIZATION_FAILED, LATEST_OFFSET,
};
use super::reader::{keep, ROUNDS};
use crate::cloud_savings::azure::{sign_in, sign_in_for};
use crate::cloud_savings::cloud::{
    answer_to, json_answer, scrub, Answer, CloudError, ConnectionSettings, URI_COMPONENT,
};
use crate::cloud_savings::clouds::Clouds;
use async_trait::async_trait;
use futures::stream::{FuturesUnordered, StreamExt};
use ou_runtime::job_places::WaitsOutside as _;
use percent_encoding::utf8_percent_encode;
use serde_json::Value;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio::time::{timeout_at, Instant};

/// The Event Hubs API version namespaces are listed with.
pub const AZURE_EVENT_HUBS_API_VERSION: &str = "2021-11-01";
/// The one an event hub is asked with, which says how many hours it keeps its events.
pub const AZURE_EVENT_HUB_API_VERSION: &str = "2024-01-01";
/// How many namespaces are read at once: each gives about 2 MB a second for each of its
/// throughput units, twice what it takes in.
pub const AZURE_EVENT_HUBS_AT_ONCE: usize = 4;
/// The client id OneUptime names itself with.
pub const AZURE_EVENT_HUBS_KAFKA_CLIENT_ID: &str = "oneuptime";
/// The longest one request to a namespace waits.
pub const AZURE_EVENT_HUBS_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a fetch waits for events when there are none.
pub const AZURE_EVENT_HUBS_FETCH_WAIT_MS: i32 = 100;
/// The most one partition answers in one fetch.
pub const AZURE_EVENT_HUBS_PARTITION_FETCH_BYTES: i32 = 1024 * 1024;
/// How many portions of events the server decodes and queues at a time, of all the connections
/// that it reads: until it is queued, one takes some 120 MB, and up to 400 MB where its events are
/// made for that.
pub const AZURE_EVENT_HUBS_PORTIONS_AT_ONCE: usize = 4;

/// The places for them. Who asked first has one first.
static PLACES: Semaphore = Semaphore::const_new(AZURE_EVENT_HUBS_PORTIONS_AT_ONCE);

const PROVIDER_TITLE: &str = "Azure";
const NO_ACCESS_MESSAGE: &str = "The app may not read the event hub.";

/// What kept a namespace from being read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventHubsProblem {
    /// The token or the role was refused.
    NoAccess,
    /// The namespace could not be reached, or answered something else.
    Unreachable,
}

impl EventHubsProblem {
    /// As Node words it: `no-access`, `unreachable`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoAccess => "no-access",
            Self::Unreachable => "unreachable",
        }
    }
}

/// A namespace of the connection's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventHubNamespace {
    /// Its name, lowercase.
    pub name: String,
    /// The region it is in, from its name.
    pub region: String,
    /// Where it takes Kafka clients.
    pub host: String,
}

/// One fetch's events of one partition, or a portion of them.
#[derive(Debug)]
pub struct EventHubBatch<'a> {
    /// The namespace they came from.
    pub namespace: &'a EventHubNamespace,
    /// The partition.
    pub partition: i32,
    /// The events, each with a value of at most an event's size.
    pub records: Vec<KafkaRecord>,
}

/// What one namespace's read did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamespaceRead {
    /// The namespace.
    pub namespace: EventHubNamespace,
    /// The events handed on.
    pub events: usize,
    /// Their bytes.
    pub bytes: i64,
    /// What kept it from being read, if anything did.
    pub problem: Option<EventHubsProblem>,
    /// That, said.
    pub message: Option<String>,
    /// The event hub is not made yet: waited for, not a problem.
    pub is_waiting: bool,
    /// The events it still holds that were not read, if any.
    pub left: Option<EventsLeft>,
    /// Its turn was over before it was read to its end: how long until it can be read on - at
    /// once, or after the time it asked for.
    pub read_on_after: Option<Duration>,
    /// The batches passed over, as their events could not be read.
    pub skipped_batches: u32,
    /// Where the first of them stands, and what kept it from being read.
    pub first_skipped: Option<String>,
}

/// Events an event hub holds that were not read yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventsLeft {
    /// When the last event read before them came, in epoch milliseconds; `None` when this read
    /// took none.
    pub since_ms: Option<i64>,
}

/// What a read did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventHubsRead {
    /// Each namespace read.
    pub namespaces: Vec<NamespaceRead>,
    /// Namespace -> partition -> the next offset to read.
    pub offsets: StreamOffsets,
    /// The events handed on.
    pub events: usize,
    /// Their bytes.
    pub bytes: i64,
    /// The read ended before every event hub was read to its end: how long until the next one
    /// can go on.
    pub read_on_after: Option<Duration>,
    /// The namespaces it had no time for: the next read begins with them.
    pub read_first: Vec<String>,
    /// Events that were read could not be handed on.
    pub failed: Option<DeliveryFailed>,
}

/// Events read that could not be handed on - the queue could not take them
/// (`AzureEventHubsDeliveryFailed`): not the namespace's trouble, so not said as it; the read
/// stops, and the events are read again next time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryFailed(pub String);

impl std::fmt::Display for DeliveryFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Events read could not be handed on: {}", self.0)
    }
}

impl std::error::Error for DeliveryFailed {}

/// Where a read's events go.
#[async_trait]
pub trait EventHubsDelivery: Send + Sync {
    /// Decodes and queues one fetch's events; `Ok` once they are queued.
    async fn deliver(&self, batch: EventHubBatch<'_>) -> Result<(), String>;

    /// A partition was read to `offset`: its events before it were handed on.
    async fn on_offset(&self, namespace: &str, partition: i32, offset: i64);

    /// The event hub let go of `events` of a partition before they were read, and holds what
    /// comes from `first` on.
    async fn on_lost(&self, namespace: &EventHubNamespace, partition: i32, events: i64, first: i64);

    /// So many batches of a namespace were passed over, as their events could not be read:
    /// `first` says where the first of them stands, and why.
    fn on_skipped(&self, namespace: &str, batches: u32, first: &str);
}

/// A stream a Kafka client talks on.
pub trait KafkaStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> KafkaStream for T {}

/// Opens the stream to a namespace (`KafkaSocketFactory`): TLS, behind the egress guard
/// ([`TlsKafkaConnector`]); a test's own.
#[async_trait]
pub trait KafkaConnector: Send + Sync {
    /// A stream to `host`'s `port`, open within `timeout`.
    async fn connect(
        &self,
        host: &str,
        port: u16,
        timeout: Duration,
    ) -> Result<Box<dyn KafkaStream>, KafkaClientError>;
}

/// TLS to a namespace's own host (`createTlsSocketFactory`, with `assertHostnameAllowed`):
/// the host is resolved once and every address checked as a data source's are - the private
/// ones too where the server blocks them - then the first that answers is dialed, and its
/// certificate must chain to a root this server trusts and name the host.
#[derive(Debug, Clone, Copy)]
pub struct TlsKafkaConnector {
    /// Whether private addresses are refused too (OneUptime Cloud, or
    /// `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`).
    pub block_private: bool,
}

#[async_trait]
impl KafkaConnector for TlsKafkaConnector {
    async fn connect(
        &self,
        host: &str,
        port: u16,
        timeout: Duration,
    ) -> Result<Box<dyn KafkaStream>, KafkaClientError> {
        let unreachable = || {
            KafkaClientError::Connection(format!(
                "Event Hubs namespace host {host} could not be reached."
            ))
        };
        let resolved: Vec<SocketAddr> =
            match tokio::time::timeout(timeout, tokio::net::lookup_host((host, port))).await {
                Ok(Ok(found)) => found.collect(),
                _ => return Err(unreachable()),
            };
        if resolved.is_empty() {
            return Err(unreachable());
        }
        // What was checked is what is dialed: the addresses resolved here, never again.
        for address in &resolved {
            if let Some(blocked) =
                ou_http_kit::egress::check_address(address.ip(), self.block_private)
            {
                return Err(KafkaClientError::Connection(format!(
                    "Event Hubs namespace host {host} is not allowed: {}.",
                    blocked.reason
                )));
            }
        }
        let connecting = ou_http_kit::connect_to_one_of(&resolved);
        let tcp = match tokio::time::timeout(timeout, connecting).await {
            Ok(Ok(tcp)) => tcp,
            Ok(Err(error)) => {
                return Err(KafkaClientError::Connection(format!(
                    "{host} could not be reached: {error}"
                )))
            }
            Err(_) => {
                return Err(KafkaClientError::Connection(format!(
                    "{host} did not answer within {} ms.",
                    timeout.as_millis()
                )))
            }
        };
        let tls = ou_http_kit::node_tls_config(ou_http_kit::CertificateCheck::Required)
            .map_err(KafkaClientError::Connection)?;
        match tokio::time::timeout(timeout, tls.connect(host, tcp)).await {
            Ok(Ok(tls)) => Ok(Box::new(tls)),
            Ok(Err(error)) => Err(KafkaClientError::Connection(format!(
                "{host} could not be reached: {error}"
            ))),
            Err(_) => Err(KafkaClientError::Connection(format!(
                "{host} did not answer within {} ms.",
                timeout.as_millis()
            ))),
        }
    }
}

/// What a namespace's trouble is, for the person setting it up (`describe`): a refused sign-in
/// is no access, anything else unreachable.
pub fn describe_kafka_error(error: &KafkaClientError) -> EventHubsProblem {
    match error {
        KafkaClientError::Authentication(_) => EventHubsProblem::NoAccess,
        KafkaClientError::Connection(_) | KafkaClientError::Protocol(_) => {
            EventHubsProblem::Unreachable
        }
    }
}

/// The same for what Microsoft Entra ID or Resource Manager answered: a refusal (400, 401, 403)
/// is no access.
pub fn describe_cloud_error(error: &CloudError) -> EventHubsProblem {
    if matches!(error.status, Some(400 | 401 | 403)) {
        EventHubsProblem::NoAccess
    } else {
        EventHubsProblem::Unreachable
    }
}

/// Why a namespace's read stopped short.
enum Failure {
    Kafka(KafkaClientError),
    Cloud(CloudError),
    Delivery(DeliveryFailed),
}

impl From<KafkaClientError> for Failure {
    fn from(error: KafkaClientError) -> Self {
        Self::Kafka(error)
    }
}

/// A connection's event hubs, read as its app.
pub struct EventHubsStream<'a> {
    /// The clouds: Microsoft Entra ID and Resource Manager.
    pub clouds: &'a Clouds,
    /// The connection's settings: its tenant, app and secret.
    pub settings: &'a ConnectionSettings,
    /// Azure Government rather than Azure.
    pub us_government: bool,
    /// What opens the stream to a namespace.
    pub connector: &'a dyn KafkaConnector,
}

impl std::fmt::Debug for EventHubsStream<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventHubsStream")
            .field("settings", &self.settings)
            .field("us_government", &self.us_government)
            .finish_non_exhaustive()
    }
}

impl EventHubsStream<'_> {
    /// The connection's namespaces, from Resource Manager - none while the group is not made
    /// (`listNamespaces`).
    pub async fn list_namespaces(
        &self,
        connection_id: &str,
        host_subscription_id: &str,
    ) -> Result<Vec<EventHubNamespace>, CloudError> {
        let group = azure_cloud_stream_names(connection_id).resource_group;
        let url = format!(
            "{}/subscriptions/{}/resourceGroups/{}/providers/Microsoft.EventHub/namespaces?api-version={AZURE_EVENT_HUBS_API_VERSION}",
            self.clouds.endpoints.azure_management(self.us_government),
            utf8_percent_encode(host_subscription_id, URI_COMPONENT),
            utf8_percent_encode(&group, URI_COMPONENT),
        );
        let token = sign_in(self.clouds, self.settings, self.us_government).await?;
        let secret = self.settings.secret_text("clientSecret");
        let body = match get_json(
            self.clouds,
            &url,
            &token,
            &secret,
            "event hubs namespaces request",
        )
        .await
        {
            Ok(body) => body,
            // The group, or the subscription's Event Hubs, not made yet.
            Err(error) if error.status == Some(404) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut namespaces = Vec::new();
        for item in body
            .get("value")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let state = item
                .get("properties")
                .and_then(|properties| properties.get("provisioningState"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let region = read_azure_cloud_stream_namespace_region(connection_id, name);
            let host = azure_event_hubs_host(name, self.us_government);
            let (Some(region), Some(host)) = (region, host) else {
                continue;
            };
            if !state.is_empty() && !state.eq_ignore_ascii_case("succeeded") {
                continue;
            }
            namespaces.push(EventHubNamespace {
                name: name.to_lowercase(),
                region,
                host,
            });
            if namespaces.len() >= AZURE_CLOUD_STREAM_MAX_NAMESPACES {
                break;
            }
        }
        namespaces.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(namespaces)
    }

    /// How long a namespace's event hub keeps its events, from Resource Manager; `None` when it
    /// does not say.
    pub async fn retention(
        &self,
        connection_id: &str,
        host_subscription_id: &str,
        namespace: &str,
    ) -> Result<Option<Duration>, CloudError> {
        let group = azure_cloud_stream_names(connection_id).resource_group;
        let url = format!(
            "{}/subscriptions/{}/resourceGroups/{}/providers/Microsoft.EventHub/namespaces/{}/eventhubs/{AZURE_CLOUD_STREAM_EVENT_HUB}?api-version={AZURE_EVENT_HUB_API_VERSION}",
            self.clouds.endpoints.azure_management(self.us_government),
            utf8_percent_encode(host_subscription_id, URI_COMPONENT),
            utf8_percent_encode(&group, URI_COMPONENT),
            utf8_percent_encode(namespace, URI_COMPONENT),
        );
        let token = sign_in(self.clouds, self.settings, self.us_government).await?;
        let secret = self.settings.secret_text("clientSecret");
        let body = get_json(self.clouds, &url, &token, &secret, "event hub request").await?;
        Ok(read_retention(&body))
    }

    /// Every namespace's events from where they were read to, [`AZURE_EVENT_HUBS_AT_ONCE`] at a
    /// time and in the order given: each gets its share of the time until `deadline` and gives at
    /// most `max_bytes`, so none waits until the others are read whole. Each fetch's events are
    /// handed on before its offsets move. Once some could not be handed on, the read stops.
    pub async fn read(
        &self,
        namespaces: &[EventHubNamespace],
        offsets: &StreamOffsets,
        max_bytes: i64,
        deadline: Instant,
        delivery: &dyn EventHubsDelivery,
    ) -> EventHubsRead {
        let is_stopped = AtomicBool::new(false);
        let mut result = EventHubsRead::default();
        let mut waiting = namespaces.iter();
        let mut turns = FuturesUnordered::new();
        loop {
            while turns.len() < AZURE_EVENT_HUBS_AT_ONCE {
                let now = Instant::now();
                if now >= deadline || is_stopped.load(Ordering::Relaxed) {
                    break;
                }
                // This one's turn, and those that come after it in the same place.
                let rounds = waiting.len().div_ceil(AZURE_EVENT_HUBS_AT_ONCE);
                let Some(namespace) = waiting.next() else {
                    break;
                };
                let time_left = deadline.saturating_duration_since(now);
                let share = time_left / u32::try_from(rounds).unwrap_or(u32::MAX);
                let turn = Turn {
                    namespace,
                    until: now + share,
                    max_bytes,
                    delivery,
                    is_stopped: &is_stopped,
                };
                let kept = offsets.get(&namespace.name).cloned().unwrap_or_default();
                turns.push(self.take_turn(turn, kept));
            }
            let Some((read, kept, failed)) = turns.next().await else {
                break;
            };
            result.events += read.events;
            result.bytes += read.bytes;
            if let Some(after) = read.read_on_after {
                result.read_on_after = Some(result.read_on_after.map_or(after, |at| at.min(after)));
                if read.events == 0 {
                    result.read_first.push(read.namespace.name.clone());
                }
            }
            result.failed = result.failed.or(failed);
            result.offsets.insert(read.namespace.name.clone(), kept);
            result.namespaces.push(read);
        }
        for namespace in waiting {
            let kept = offsets.get(&namespace.name).cloned().unwrap_or_default();
            result.offsets.insert(namespace.name.clone(), kept);
            result.read_first.push(namespace.name.clone());
            result.read_on_after = Some(Duration::ZERO);
        }
        result
    }

    /// One namespace's turn: what it did, the offsets it got to and, when its events could not be
    /// handed on, that.
    async fn take_turn(
        &self,
        turn: Turn<'_>,
        mut offsets: BTreeMap<i32, i64>,
    ) -> (NamespaceRead, BTreeMap<i32, i64>, Option<DeliveryFailed>) {
        let mut read = NamespaceRead {
            namespace: turn.namespace.clone(),
            events: 0,
            bytes: 0,
            problem: None,
            message: None,
            is_waiting: false,
            left: None,
            read_on_after: None,
            skipped_batches: 0,
            first_skipped: None,
        };
        let mut failed = None;
        match self.read_namespace(&turn, &mut offsets, &mut read).await {
            Ok(()) => {}
            Err(Failure::Delivery(error)) => {
                // The others end with the fetch they are at: what they handed on is not read again.
                turn.is_stopped.store(true, Ordering::Relaxed);
                failed = Some(error);
            }
            Err(Failure::Kafka(error)) => {
                read.problem = Some(describe_kafka_error(&error));
                read.message = Some(error.to_string());
            }
            Err(Failure::Cloud(error)) => {
                read.problem = Some(describe_cloud_error(&error));
                read.message = Some(error.message);
            }
        }
        // Also of a turn that ends with an error: the next one begins behind them.
        if let Some(first) = &read.first_skipped {
            turn.delivery
                .on_skipped(&turn.namespace.name, read.skipped_batches, first);
        }
        (read, offsets, failed)
    }

    async fn read_namespace(
        &self,
        turn: &Turn<'_>,
        offsets: &mut BTreeMap<i32, i64>,
        read: &mut NamespaceRead,
    ) -> Result<(), Failure> {
        let Some((client, partitions)) = self.open(turn, read).await? else {
            return Ok(());
        };
        let mut hub = OpenHub {
            client,
            places: BTreeMap::new(),
            pause: Duration::ZERO,
        };
        hub.find_places(&partitions, turn, offsets).await?;
        let outcome = hub.read_events(turn, offsets, read).await;
        read.left = hub.left();
        if read.left.is_some() {
            keep(&ROUNDS, &turn.namespace.name, hub.read_in_round());
        }
        outcome?;
        for (partition, place) in &hub.places {
            offsets.insert(*partition, place.next);
        }
        Ok(())
    }

    /// Signs in to a namespace and asks for its event hub's partitions: nothing when that is not
    /// made yet, or may not be read.
    async fn open(
        &self,
        turn: &Turn<'_>,
        read: &mut NamespaceRead,
    ) -> Result<Option<(HubClient, Vec<i32>)>, Failure> {
        let namespace = turn.namespace;
        let token = sign_in_for(
            self.clouds,
            self.settings,
            self.us_government,
            &format!("https://{}/.default", namespace.host),
        )
        .await
        .map_err(Failure::Cloud)?;
        // Never past its own turn, however a namespace stalls.
        let timeout = turn
            .until
            .saturating_duration_since(Instant::now())
            .min(AZURE_EVENT_HUBS_TIMEOUT)
            .max(Duration::from_secs(1));
        let stream = self
            .connector
            .connect(&namespace.host, AZURE_EVENT_HUBS_KAFKA_PORT, timeout)
            .await?;
        // A fetch's answer and its framing: never more is held.
        let max_frame_bytes =
            usize::try_from(CLOUD_STREAM_EVENT_HUB_MAX_FETCH_BYTES).unwrap_or(4 << 20) + 64 * 1024;
        let mut client = KafkaClient::new(
            stream,
            &namespace.host,
            AZURE_EVENT_HUBS_KAFKA_CLIENT_ID,
            timeout,
            max_frame_bytes,
        );
        client.read_api_versions().await?;
        client.authenticate_with_token(&token).await?;
        let (_, topic) = client.get_metadata(AZURE_CLOUD_STREAM_EVENT_HUB).await?;
        let topic = match topic {
            Some(topic) if topic.error_code == KAFKA_ERROR_NONE => topic,
            Some(topic) if topic.error_code == KAFKA_ERROR_TOPIC_AUTHORIZATION_FAILED => {
                read.problem = Some(EventHubsProblem::NoAccess);
                read.message = Some(NO_ACCESS_MESSAGE.to_string());
                return Ok(None);
            }
            _ => {
                read.is_waiting = true;
                return Ok(None);
            }
        };
        let mut partitions: Vec<i32> = topic
            .partitions
            .iter()
            .filter(|partition| partition.error_code == KAFKA_ERROR_NONE)
            .map(|partition| partition.partition)
            .filter(|partition| (0..AZURE_CLOUD_STREAM_MAX_PARTITIONS).contains(partition))
            .collect();
        partitions.sort_unstable();
        partitions.dedup();
        Ok(Some((client, partitions)))
    }
}

/// What one namespace's turn in a read may take.
struct Turn<'a> {
    namespace: &'a EventHubNamespace,
    /// Its share of the read's time ends then.
    until: Instant,
    max_bytes: i64,
    delivery: &'a dyn EventHubsDelivery,
    /// Set once events could not be handed on.
    is_stopped: &'a AtomicBool,
}

fn size_of_event(record: &KafkaRecord) -> usize {
    record.value.as_ref().map_or(0, Vec::len)
}

/// A fetch's events in the portions they are handed on in, each at most the size of the largest
/// event, since decoding takes many times their size. What is not packed is one portion, as a fetch
/// asks for no more of a partition.
fn portions_of(records: impl Iterator<Item = KafkaRecord>) -> Vec<Vec<KafkaRecord>> {
    let mut portions: Vec<Vec<KafkaRecord>> = Vec::new();
    let mut bytes = 0;
    for record in records {
        bytes += size_of_event(&record);
        match portions.last_mut() {
            Some(portion) if bytes <= CLOUD_STREAM_EVENT_HUB_MAX_EVENT_BYTES => {
                portion.push(record);
            }
            _ => {
                bytes = size_of_event(&record);
                portions.push(vec![record]);
            }
        }
    }
    portions
}

/// A place to hand on a portion of events, unless none was free until then.
async fn place_until(then: Instant) -> Option<SemaphorePermit<'static>> {
    if let Ok(place) = PLACES.try_acquire() {
        return Some(place);
    }
    // The job that reads keeps no other one from the database while it waits.
    let place = timeout_at(then, PLACES.acquire()).outside().await;
    place.ok()?.ok()
}

type HubClient = KafkaClient<Box<dyn KafkaStream>>;

/// Where a partition is read to.
struct Place {
    /// The offset of the next event to read.
    next: i64,
    /// The one after its last event.
    end: i64,
    /// When the last event read came, in epoch milliseconds.
    read_to_ms: Option<i64>,
    /// It gives no more in this turn.
    is_done: bool,
    /// It was read in this round.
    is_read: bool,
}

/// A namespace's event hub while it is read, in rounds: each partition that holds events is read
/// before any is read again.
struct OpenHub {
    client: HubClient,
    places: BTreeMap<i32, Place>,
    /// How long it asked to wait before the next fetch.
    pause: Duration,
}

impl OpenHub {
    /// Where to read each partition from: where it was read to, or its first event when it was
    /// never read, holds that no more, or is of an event hub made again. One whose offsets the
    /// broker does not tell is left for the next read.
    async fn find_places(
        &mut self,
        partitions: &[i32],
        turn: &Turn<'_>,
        offsets: &mut BTreeMap<i32, i64>,
    ) -> Result<(), Failure> {
        let first = list_offsets(&mut self.client, partitions, EARLIEST_OFFSET).await?;
        let end = list_offsets(&mut self.client, partitions, LATEST_OFFSET).await?;
        let round = ROUNDS.lock().remove(&turn.namespace.name);
        let round = round.map(|(_, read)| read).unwrap_or_default();
        for (partition, first) in first {
            let Some(end) = end.get(&partition).copied() else {
                continue;
            };
            // One that holds nothing begins where it ends.
            let first = first.min(end);
            let stored = offsets.get(&partition).copied();
            if let Some(stored) = stored.filter(|stored| *stored < first) {
                turn.lose(partition, stored, first).await;
                offsets.insert(partition, first);
            }
            let place = Place {
                next: stored
                    .filter(|stored| (first..=end).contains(stored))
                    .unwrap_or(first),
                end,
                read_to_ms: None,
                is_done: false,
                is_read: round.contains(&partition),
            };
            self.places.insert(partition, place);
        }
        Ok(())
    }

    /// The partitions that were read in this round.
    fn read_in_round(&self) -> Vec<i32> {
        let read = self.places.iter().filter(|(_, place)| place.is_read);
        read.map(|(partition, _)| *partition).collect()
    }

    /// What to ask for next: the partitions that hold events and were not read in this round, as
    /// a fetch may have no room for all of them.
    fn next_fetch(&mut self, max_bytes: i32) -> Vec<FetchPartitionRequest> {
        let is_next = |place: &Place| place.holds_more() && !place.is_read;
        if !self.places.values().any(is_next) {
            for place in self.places.values_mut() {
                place.is_read = false;
            }
        }
        let next = self.places.iter().filter(|(_, place)| is_next(place));
        next.map(|(partition, place)| FetchPartitionRequest {
            partition: *partition,
            offset: place.next,
            max_bytes: AZURE_EVENT_HUBS_PARTITION_FETCH_BYTES.min(max_bytes),
        })
        .collect()
    }

    /// Reads until every partition is read to its end, or the turn is over.
    async fn read_events(
        &mut self,
        turn: &Turn<'_>,
        offsets: &mut BTreeMap<i32, i64>,
        read: &mut NamespaceRead,
    ) -> Result<(), Failure> {
        loop {
            let bytes_left = turn.max_bytes - read.bytes;
            let max_bytes = i32::try_from(bytes_left).unwrap_or(i32::MAX);
            let asked = self.next_fetch(max_bytes);
            if asked.is_empty() {
                return Ok(());
            }
            let is_over = Instant::now() + self.pause >= turn.until;
            if is_over || bytes_left <= 0 || turn.is_stopped.load(Ordering::Relaxed) {
                read.read_on_after = Some(self.pause);
                return Ok(());
            }
            // Asked to slow down: the namespace gives no more than its throughput units allow.
            tokio::time::sleep(self.pause).await;
            let (throttle_time_ms, fetched) = self
                .client
                .fetch(
                    AZURE_CLOUD_STREAM_EVENT_HUB,
                    &asked,
                    AZURE_EVENT_HUBS_FETCH_WAIT_MS,
                    1,
                    CLOUD_STREAM_EVENT_HUB_MAX_FETCH_BYTES.min(max_bytes),
                )
                .await?;
            self.pause = Duration::from_millis(u64::try_from(throttle_time_ms).unwrap_or(0));
            for partition in fetched {
                if !self.take(partition, turn, offsets, read).await? {
                    return Ok(());
                }
            }
            self.end_without_progress(&asked);
        }
    }

    /// Partitions of which a fetch brought nothing whole, and of no other one either, are read as
    /// far as they can be now.
    fn end_without_progress(&mut self, asked: &[FetchPartitionRequest]) {
        let has_moved = |asked: &FetchPartitionRequest| {
            let place = self.places.get(&asked.partition);
            place.is_some_and(|place| place.next != asked.offset)
        };
        if asked.iter().any(has_moved) {
            return;
        }
        for asked in asked {
            if let Some(place) = self.places.get_mut(&asked.partition) {
                place.is_done = true;
            }
        }
    }

    /// Hands on what a fetch brought of one partition, and moves it on; `false` when the event
    /// hub may no longer be read, or the turn is over.
    async fn take(
        &mut self,
        fetched: KafkaFetchedPartition,
        turn: &Turn<'_>,
        offsets: &mut BTreeMap<i32, i64>,
        read: &mut NamespaceRead,
    ) -> Result<bool, Failure> {
        let partition = fetched.partition;
        let Some(place) = self
            .places
            .get_mut(&partition)
            .filter(|place| place.holds_more())
        else {
            return Ok(true);
        };
        match fetched.error_code {
            KAFKA_ERROR_NONE => {}
            KAFKA_ERROR_OFFSET_OUT_OF_RANGE => {
                // Retention went past it while reading: from the earliest it holds now.
                let first = list_offsets(&mut self.client, &[partition], EARLIEST_OFFSET).await?;
                match first.get(&partition).filter(|first| **first > place.next) {
                    Some(first) => {
                        turn.lose(partition, place.next, *first).await;
                        offsets.insert(partition, *first);
                        place.next = *first;
                    }
                    None => place.is_done = true,
                }
                return Ok(true);
            }
            KAFKA_ERROR_TOPIC_AUTHORIZATION_FAILED => {
                read.problem = Some(EventHubsProblem::NoAccess);
                read.message = Some(NO_ACCESS_MESSAGE.to_string());
                return Ok(false);
            }
            _ => {
                place.is_done = true;
                return Ok(true);
            }
        }
        place.end = place.end.max(fetched.high_watermark);
        let from = place.next;
        let Some(next) = fetched.next_offset.filter(|next| *next > from) else {
            return Ok(true);
        };
        // Also where its events are not taken: the others then come before it.
        place.is_read = true;
        if let Some((offset, why)) = fetched.skipped.first {
            read.skipped_batches += fetched.skipped.count;
            read.first_skipped.get_or_insert_with(|| {
                format!("The first, at offset {offset} of partition {partition}, {why}.")
            });
        }
        let came_at = fetched.records.iter().map(|record| record.timestamp_ms);
        let read_to_ms = came_at.max().filter(|came_at| *came_at > 0);
        let records = fetched.records.into_iter().filter(|record| {
            record.offset >= from
                && record.value.as_ref().is_some_and(|value| {
                    !value.is_empty() && value.len() <= CLOUD_STREAM_EVENT_HUB_MAX_EVENT_BYTES
                })
        });
        let mut portions = portions_of(records).into_iter().peekable();
        while let Some(records) = portions.next() {
            let events = records.len();
            let bytes: usize = records.iter().map(size_of_event).sum();
            let came_at = records.iter().map(|record| record.timestamp_ms).max();
            // The first one is handed on however long the fetch took.
            let is_late = place.next > from && Instant::now() >= turn.until;
            if is_late || !turn.hand_on(partition, records).await? {
                read.read_on_after = Some(self.pause);
                return Ok(false);
            }
            read.bytes += i64::try_from(bytes).unwrap_or(i64::MAX);
            read.events += events;
            // What was taken is not read again, also when the portion behind it is not taken.
            if let Some(behind) = portions.peek().and_then(|portion| portion.first()) {
                place.next = behind.offset;
                place.read_to_ms = came_at.filter(|at| *at > 0).or(place.read_to_ms);
                offsets.insert(partition, behind.offset);
                turn.delivery
                    .on_offset(&turn.namespace.name, partition, behind.offset)
                    .await;
            }
        }
        place.next = next;
        place.read_to_ms = read_to_ms.or(place.read_to_ms);
        offsets.insert(partition, next);
        turn.delivery
            .on_offset(&turn.namespace.name, partition, next)
            .await;
        Ok(true)
    }

    /// The events it still holds that were not read.
    fn left(&self) -> Option<EventsLeft> {
        let read_to: Vec<Option<i64>> = self
            .places
            .values()
            .filter(|place| place.next < place.end)
            .map(|place| place.read_to_ms)
            .collect();
        (!read_to.is_empty()).then(|| EventsLeft {
            since_ms: read_to.into_iter().flatten().min(),
        })
    }
}

impl Place {
    fn holds_more(&self) -> bool {
        !self.is_done && self.next < self.end
    }
}

impl Turn<'_> {
    /// Hands on a portion of a partition's events as soon as there is a place for it; `false` when
    /// the turn was over before.
    async fn hand_on(&self, partition: i32, records: Vec<KafkaRecord>) -> Result<bool, Failure> {
        let Some(_place) = place_until(self.until).await else {
            return Ok(false);
        };
        let batch = EventHubBatch {
            namespace: self.namespace,
            partition,
            records,
        };
        let handed_on = self.delivery.deliver(batch).await;
        handed_on.map_err(|error| Failure::Delivery(DeliveryFailed(error)))?;
        Ok(true)
    }

    /// The event hub let go of a partition's events from `from` to `first` before they were read.
    async fn lose(&self, partition: i32, from: i64, first: i64) {
        self.delivery
            .on_lost(self.namespace, partition, first - from, first)
            .await;
    }
}

/// How long an event hub keeps its events, as Resource Manager writes it: by the hour, or by the
/// day where that is all it says. A compacted one keeps them for good, which is a year here.
fn read_retention(event_hub: &Value) -> Option<Duration> {
    let properties = event_hub.get("properties")?;
    let hours = properties
        .get("retentionDescription")
        .and_then(|retention| retention.get("retentionTimeInHours"))
        .and_then(Value::as_u64)
        .filter(|hours| *hours > 0);
    let days = properties
        .get("messageRetentionInDays")
        .and_then(Value::as_u64)
        .filter(|days| *days > 0);
    let hours = hours.or_else(|| days.map(|days| days.saturating_mul(24)))?;
    Some(Duration::from_secs(hours.min(365 * 24) * 60 * 60))
}

/// Each partition's offset at `timestamp`, those the broker answered without an error.
async fn list_offsets(
    client: &mut HubClient,
    partitions: &[i32],
    timestamp: i64,
) -> Result<BTreeMap<i32, i64>, KafkaClientError> {
    if partitions.is_empty() {
        return Ok(BTreeMap::new());
    }
    Ok(client
        .list_offsets(AZURE_CLOUD_STREAM_EVENT_HUB, partitions, timestamp)
        .await?
        .into_iter()
        .filter(|answer| answer.error_code == KAFKA_ERROR_NONE && answer.offset >= 0)
        .map(|answer| (answer.partition, answer.offset))
        .collect())
}

/// What Resource Manager said of a failure, in its own words.
fn arm_message(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|body| {
            body.get("error")
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default()
}

/// A GET on the management host, signed in as the app, sent again while Azure fails for now
/// (`getJson`).
async fn get_json(
    clouds: &Clouds,
    url: &str,
    token: &str,
    secret: &str,
    step: &str,
) -> Result<Value, CloudError> {
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let request = clouds
            .http
            .get(url)
            .bearer_auth(token)
            .header(reqwest::header::ACCEPT, "application/json");
        let answer = match answer_to(request).await {
            Ok(answer) => answer,
            Err(error) => {
                if attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error));
            }
        };
        let Answer { status, text, .. } = answer;
        if (200..300).contains(&status) {
            return json_answer(PROVIDER_TITLE, step, text.as_bytes());
        }
        if matches!(status, 429 | 500 | 502 | 503 | 504) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue;
        }
        let secrets = [secret, token];
        return Err(CloudError::from_status(
            scrub(
                &format!(
                    "{PROVIDER_TITLE} {step} failed with HTTP {status}: {}",
                    arm_message(&text)
                ),
                &secrets,
            ),
            status,
            scrub(&text, &secrets),
        ));
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::Router;
    use parking_lot::Mutex;
    use std::collections::VecDeque;
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    #[test]
    fn an_event_hub_says_how_long_it_keeps_its_events() {
        let hours = |properties: Value| {
            let kept = read_retention(&serde_json::json!({ "properties": properties }));
            kept.map(|kept| kept.as_secs() / 3600)
        };
        assert_eq!(
            hours(serde_json::json!({
                "messageRetentionInDays": 1,
                "retentionDescription": { "cleanupPolicy": "Delete", "retentionTimeInHours": 6 }
            })),
            Some(6)
        );
        assert_eq!(
            hours(serde_json::json!({ "messageRetentionInDays": 7 })),
            Some(168)
        );
        assert_eq!(
            hours(serde_json::json!({ "messageRetentionInDays": i64::MAX })),
            Some(365 * 24)
        );
        assert_eq!(hours(serde_json::json!({ "partitionCount": 2 })), None);
    }

    #[tokio::test]
    async fn event_hubs_coverage_push_helpers_tls_guard_and_get_json(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. Enum Display/as_str, error classification, Debug
        assert_eq!(EventHubsProblem::NoAccess.as_str(), "no-access");
        assert_eq!(EventHubsProblem::Unreachable.as_str(), "unreachable");
        assert!(DeliveryFailed("queue down".into())
            .to_string()
            .contains("queue down"));
        assert_eq!(
            describe_kafka_error(&KafkaClientError::Authentication("bad".into())),
            EventHubsProblem::NoAccess
        );
        assert_eq!(
            describe_kafka_error(&KafkaClientError::Connection("closed".into())),
            EventHubsProblem::Unreachable
        );
        assert_eq!(
            describe_kafka_error(&KafkaClientError::Protocol("bad frame".into())),
            EventHubsProblem::Unreachable
        );
        assert_eq!(
            describe_cloud_error(&CloudError::from_status("denied", 403, String::new())),
            EventHubsProblem::NoAccess
        );
        assert_eq!(
            describe_cloud_error(&CloudError::from_status("err", 500, String::new())),
            EventHubsProblem::Unreachable
        );

        // 2. TlsKafkaConnector egress guard & unreachable
        let tls = TlsKafkaConnector {
            block_private: true,
        };
        assert!(tls
            .connect("127.0.0.1", 9093, Duration::from_secs(2))
            .await
            .is_err());
        assert!(tls
            .connect("nonexistent.invalid", 9093, Duration::from_secs(2))
            .await
            .is_err());

        // 3. get_json retry + 403 + unreachable + EventHubsStream Debug
        let queue = Arc::new(Mutex::new(VecDeque::from([
            (StatusCode::SERVICE_UNAVAILABLE, "busy".to_string()),
            (StatusCode::OK, r#"{"value":[]}"#.to_string()),
            (
                StatusCode::FORBIDDEN,
                r#"{"error":{"message":"denied"}}"#.to_string(),
            ),
        ])));
        let q_srv = Arc::clone(&queue);
        let app = Router::new().fallback(any(move || {
            let q_srv = Arc::clone(&q_srv);
            async move {
                q_srv
                    .lock()
                    .pop_front()
                    .unwrap_or((StatusCode::OK, "{}".to_string()))
            }
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let clouds = Clouds::local(
            &format!("http://{addr}"),
            AwsKeys {
                access_key_id: "AKIA".into(),
                secret_access_key: "sec".into(),
                session_token: None,
            },
        )
        .map_err(|e| e.to_string())?;
        let dead = Clouds::local(
            "http://127.0.0.1:1",
            AwsKeys {
                access_key_id: "AKIA".into(),
                secret_access_key: "sec".into(),
                session_token: None,
            },
        )
        .map_err(|e| e.to_string())?;

        let settings = ConnectionSettings {
            project_id: Uuid::new_v4(),
            connection_id: Uuid::new_v4(),
            provider: "azure".into(),
            config: serde_json::Map::new(),
            secrets: serde_json::Map::new(),
        };
        let stream = EventHubsStream {
            clouds: &clouds,
            settings: &settings,
            us_government: false,
            connector: &tls,
        };
        assert!(format!("{stream:?}").contains("EventHubsStream"));

        assert!(
            get_json(&clouds, &format!("http://{addr}/ns"), "tok", "sec", "list")
                .await
                .is_ok()
        );
        assert!(
            get_json(&clouds, &format!("http://{addr}/ns"), "tok", "sec", "list")
                .await
                .is_err()
        );
        assert!(
            get_json(&dead, "http://127.0.0.1:1/ns", "tok", "sec", "list")
                .await
                .is_err()
        );
        assert_eq!(arm_message(r#"{"error":{"message":"hello"}}"#), "hello");
        assert_eq!(arm_message("bad"), "");

        srv.abort();
        Ok(())
    }
}
