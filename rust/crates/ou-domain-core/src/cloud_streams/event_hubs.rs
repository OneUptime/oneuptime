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
//! A read takes at most `max_bytes` of events and stops at its deadline; what is left waits for
//! the next read, and Event Hubs keeps it. An answer is at most
//! [`CLOUD_STREAM_EVENT_HUB_MAX_FETCH_BYTES`] and a little more, and an event past
//! [`CLOUD_STREAM_EVENT_HUB_MAX_EVENT_BYTES`] is left out. Trouble is said per namespace:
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
    FetchPartitionRequest, KafkaRecord, EARLIEST_OFFSET, KAFKA_ERROR_NONE,
    KAFKA_ERROR_OFFSET_OUT_OF_RANGE, KAFKA_ERROR_TOPIC_AUTHORIZATION_FAILED, LATEST_OFFSET,
};
use crate::cloud_savings::azure::{sign_in, sign_in_for};
use crate::cloud_savings::cloud::{scrub, CloudError, ConnectionSettings, URI_COMPONENT};
use crate::cloud_savings::clouds::Clouds;
use async_trait::async_trait;
use percent_encoding::utf8_percent_encode;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::time::Instant;

/// The Event Hubs API version namespaces are listed with.
pub const AZURE_EVENT_HUBS_API_VERSION: &str = "2021-11-01";
/// The client id OneUptime names itself with.
pub const AZURE_EVENT_HUBS_KAFKA_CLIENT_ID: &str = "oneuptime";
/// The longest one request to a namespace waits.
pub const AZURE_EVENT_HUBS_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a fetch waits for events when there are none.
pub const AZURE_EVENT_HUBS_FETCH_WAIT_MS: i32 = 100;
/// The most one partition answers in one fetch.
pub const AZURE_EVENT_HUBS_PARTITION_FETCH_BYTES: i32 = 1024 * 1024;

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

/// One fetch's events of one partition.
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
    /// The read stopped at its bytes or its deadline.
    pub is_budget_spent: bool,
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
        let tcp = match tokio::time::timeout(timeout, tokio::net::TcpStream::connect(&resolved[..]))
            .await
        {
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
        let config = ou_http_kit::node_tls_config(ou_http_kit::CertificateCheck::Required)
            .map_err(KafkaClientError::Connection)?;
        let name = tokio_rustls::rustls::pki_types::ServerName::try_from(host.to_string())
            .map_err(|_| unreachable())?;
        let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
        match tokio::time::timeout(timeout, connector.connect(name, tcp)).await {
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

    /// Every namespace's events from where they were read to, within `max_bytes` and the
    /// deadline: each fetch's events handed on before its offsets move, and the offsets reached
    /// (`read`). Fails only when events could not be handed on.
    pub async fn read(
        &self,
        namespaces: &[EventHubNamespace],
        offsets: &StreamOffsets,
        max_bytes: i64,
        deadline: Instant,
        delivery: &dyn EventHubsDelivery,
    ) -> Result<EventHubsRead, DeliveryFailed> {
        let mut result = EventHubsRead::default();
        for namespace in namespaces {
            let mut kept = offsets.get(&namespace.name).cloned().unwrap_or_default();
            if result.bytes >= max_bytes || Instant::now() >= deadline {
                result.is_budget_spent = true;
                result.offsets.insert(namespace.name.clone(), kept);
                continue;
            }
            let mut read = NamespaceRead {
                namespace: namespace.clone(),
                events: 0,
                bytes: 0,
                problem: None,
                message: None,
                is_waiting: false,
            };
            let outcome = self
                .read_namespace(
                    namespace,
                    &mut kept,
                    max_bytes - result.bytes,
                    deadline,
                    delivery,
                    &mut read,
                    &mut result.is_budget_spent,
                )
                .await;
            result.offsets.insert(namespace.name.clone(), kept);
            match outcome {
                Ok(()) => {}
                Err(Failure::Delivery(error)) => return Err(error),
                Err(Failure::Kafka(error)) => {
                    read.problem = Some(describe_kafka_error(&error));
                    read.message = Some(error.to_string());
                }
                Err(Failure::Cloud(error)) => {
                    read.problem = Some(describe_cloud_error(&error));
                    read.message = Some(error.message.clone());
                }
            }
            result.events += read.events;
            result.bytes += read.bytes;
            result.namespaces.push(read);
        }
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    async fn read_namespace(
        &self,
        namespace: &EventHubNamespace,
        offsets: &mut BTreeMap<i32, i64>,
        max_bytes: i64,
        deadline: Instant,
        delivery: &dyn EventHubsDelivery,
        read: &mut NamespaceRead,
        is_budget_spent: &mut bool,
    ) -> Result<(), Failure> {
        let hub = AZURE_CLOUD_STREAM_EVENT_HUB;
        let token = sign_in_for(
            self.clouds,
            self.settings,
            self.us_government,
            &format!("https://{}/.default", namespace.host),
        )
        .await
        .map_err(Failure::Cloud)?;
        // Never past the read's own deadline, however a namespace stalls.
        let timeout = deadline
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
        let (_, topic) = client.get_metadata(hub).await?;
        let topic = match topic {
            Some(topic) if topic.error_code == KAFKA_ERROR_NONE => topic,
            Some(topic) if topic.error_code == KAFKA_ERROR_TOPIC_AUTHORIZATION_FAILED => {
                read.problem = Some(EventHubsProblem::NoAccess);
                read.message = Some(NO_ACCESS_MESSAGE.to_string());
                return Ok(());
            }
            _ => {
                read.is_waiting = true;
                return Ok(());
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
        let earliest = list_offsets(&mut client, hub, &partitions, EARLIEST_OFFSET).await?;
        let mut latest = list_offsets(&mut client, hub, &partitions, LATEST_OFFSET).await?;
        let mut positions: BTreeMap<i32, i64> = BTreeMap::new();
        for partition in &partitions {
            let first = earliest.get(partition).copied().unwrap_or(0);
            let last = latest.get(partition).copied().unwrap_or(first);
            // Never read, gone past by retention, or an event hub made again: from its first.
            let position = match offsets.get(partition) {
                Some(stored) if (first..=last).contains(stored) => *stored,
                _ => first,
            };
            positions.insert(*partition, position);
        }
        let mut done: BTreeSet<i32> = BTreeSet::new();
        loop {
            let active: Vec<i32> = partitions
                .iter()
                .copied()
                .filter(|partition| {
                    !done.contains(partition)
                        && positions.get(partition).copied().unwrap_or(0)
                            < latest.get(partition).copied().unwrap_or(0)
                })
                .collect();
            if active.is_empty() {
                break;
            }
            let bytes_left = max_bytes - read.bytes;
            if bytes_left <= 0 || Instant::now() >= deadline {
                *is_budget_spent = true;
                break;
            }
            let bytes_left = i32::try_from(bytes_left).unwrap_or(i32::MAX);
            let asked: Vec<FetchPartitionRequest> = active
                .iter()
                .map(|partition| FetchPartitionRequest {
                    partition: *partition,
                    offset: positions.get(partition).copied().unwrap_or(0),
                    max_bytes: AZURE_EVENT_HUBS_PARTITION_FETCH_BYTES.min(bytes_left),
                })
                .collect();
            let (throttle_time_ms, fetched_partitions) = client
                .fetch(
                    hub,
                    &asked,
                    AZURE_EVENT_HUBS_FETCH_WAIT_MS,
                    1,
                    CLOUD_STREAM_EVENT_HUB_MAX_FETCH_BYTES.min(bytes_left),
                )
                .await?;
            for fetched in fetched_partitions {
                if !active.contains(&fetched.partition) {
                    continue;
                }
                if fetched.error_code == KAFKA_ERROR_OFFSET_OUT_OF_RANGE {
                    // Retention went past it while reading: from the earliest it holds now.
                    let now = list_offsets(&mut client, hub, &[fetched.partition], EARLIEST_OFFSET)
                        .await?;
                    positions.insert(
                        fetched.partition,
                        now.get(&fetched.partition).copied().unwrap_or(0),
                    );
                    continue;
                }
                if fetched.error_code == KAFKA_ERROR_TOPIC_AUTHORIZATION_FAILED {
                    read.problem = Some(EventHubsProblem::NoAccess);
                    read.message = Some(NO_ACCESS_MESSAGE.to_string());
                    return Ok(());
                }
                if fetched.error_code != KAFKA_ERROR_NONE {
                    done.insert(fetched.partition);
                    continue;
                }
                if fetched.high_watermark > latest.get(&fetched.partition).copied().unwrap_or(0) {
                    latest.insert(fetched.partition, fetched.high_watermark);
                }
                let position = positions.get(&fetched.partition).copied().unwrap_or(0);
                let next = match fetched.next_offset {
                    Some(next) if next > position => next,
                    // Nothing whole came back: the partition is read as far as it can be now.
                    _ => {
                        done.insert(fetched.partition);
                        continue;
                    }
                };
                let records: Vec<KafkaRecord> = fetched
                    .records
                    .into_iter()
                    .filter(|record| {
                        record.offset >= position
                            && record.value.as_ref().is_some_and(|value| {
                                !value.is_empty()
                                    && value.len() <= CLOUD_STREAM_EVENT_HUB_MAX_EVENT_BYTES
                            })
                    })
                    .collect();
                if !records.is_empty() {
                    let events = records.len();
                    let bytes: usize = records
                        .iter()
                        .map(|record| record.value.as_ref().map_or(0, Vec::len))
                        .sum();
                    delivery
                        .deliver(EventHubBatch {
                            namespace,
                            partition: fetched.partition,
                            records,
                        })
                        .await
                        .map_err(|error| Failure::Delivery(DeliveryFailed(error)))?;
                    read.bytes += i64::try_from(bytes).unwrap_or(i64::MAX);
                    read.events += events;
                }
                positions.insert(fetched.partition, next);
                offsets.insert(fetched.partition, next);
                delivery
                    .on_offset(&namespace.name, fetched.partition, next)
                    .await;
            }
            // Asked to slow down: the rest waits for the next read.
            if throttle_time_ms > 0 {
                break;
            }
        }
        for (partition, position) in positions {
            offsets.insert(partition, position);
        }
        Ok(())
    }
}

/// Each partition's offset at `timestamp`, those the broker answered without an error.
async fn list_offsets(
    client: &mut KafkaClient<Box<dyn KafkaStream>>,
    hub: &str,
    partitions: &[i32],
    timestamp: i64,
) -> Result<BTreeMap<i32, i64>, KafkaClientError> {
    if partitions.is_empty() {
        return Ok(BTreeMap::new());
    }
    Ok(client
        .list_offsets(hub, partitions, timestamp)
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
        let response = match clouds
            .http
            .get(url)
            .bearer_auth(token)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => {
                if attempt < clouds.attempts {
                    clouds.pause(attempt).await;
                    continue;
                }
                return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error));
            }
        };
        let status = response.status().as_u16();
        let text = response.text().await.unwrap_or_default();
        if (200..300).contains(&status) {
            return Ok(serde_json::from_str(&text).unwrap_or(Value::Null));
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
    use tokio::net::TcpListener;
    use uuid::Uuid;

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
