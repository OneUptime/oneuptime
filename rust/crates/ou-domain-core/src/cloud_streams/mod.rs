//! What reads a cloud connection's streams (#14928, Node's `CloudStreamReader` and
//! `Azure/AzureEventHubsStream`): an Azure connection that streams its metrics and logs has
//! them read from its event hubs, over the Kafka protocol Event Hubs speaks.
//!
//! - [`kafka_protocol`]: the six Kafka requests a partition reader sends, and their answers.

pub mod kafka_protocol;
