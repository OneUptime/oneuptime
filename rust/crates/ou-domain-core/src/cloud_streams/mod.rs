//! What reads a cloud connection's streams (#14928, Node's `CloudStreamReader` and
//! `Azure/AzureEventHubsStream`): an Azure connection that streams its metrics and logs has
//! them read from its event hubs, over the Kafka protocol Event Hubs speaks.
//!
//! - [`kafka_protocol`]: the six Kafka requests a partition reader sends, and their answers;
//! - [`kafka_client`]: one connection to a broker, and those requests made on it;
//! - [`azure`]: what the streaming command makes, by name, and where each event hub was read to;
//! - [`event_hubs`]: a connection's namespaces, and their events read from where they stopped;
//! - `behind`: how far behind they are and what was lost, for the connection and by email;
//! - [`diagnostic_records`]: Azure Monitor's diagnostic records, as OTLP metrics and logs;
//! - [`stream_summary`]: the notes a read leaves on the connection's stream summary;
//! - [`reader`]: one read of a connection's event hubs, into its project's telemetry.

pub mod azure;
mod behind;
pub mod diagnostic_records;
pub mod event_hubs;
pub mod kafka_client;
pub mod kafka_protocol;
pub mod reader;
pub mod stream_summary;
