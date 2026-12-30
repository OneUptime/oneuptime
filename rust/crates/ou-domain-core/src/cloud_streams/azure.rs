//! What the Azure streaming command makes, by name, and where OneUptime read each event hub
//! to (Node's `Types/CloudConnection/CloudStreamAzure.ts` and the Event Hubs limits of
//! `CloudStream.ts`, #14928).
//!
//! The command puts an Event Hubs namespace in each region the subscriptions have resources
//! in - `oneuptime-<8 hex>-<region>`, in the resource group `oneuptime-stream-<8 hex>` of the
//! first subscription - each with one event hub, `oneuptime`. A read finds them by those names
//! and keeps, in `CloudConnection.streamState`, the subscription they are in and the next
//! offset of each partition of each namespace's event hub.

use crate::cloud_connections::get_cloud_stream_suffix;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// The event hub of every namespace the command makes.
pub const AZURE_CLOUD_STREAM_EVENT_HUB: &str = "oneuptime";
/// Where a namespace takes Kafka clients.
pub const AZURE_EVENT_HUBS_KAFKA_PORT: u16 = 9093;
/// The most namespaces a connection is read in.
pub const AZURE_CLOUD_STREAM_MAX_NAMESPACES: usize = 64;
/// The most partitions an event hub is read in.
pub const AZURE_CLOUD_STREAM_MAX_PARTITIONS: i32 = 32;
/// The most bytes of events one read takes of each event hub.
pub const CLOUD_STREAM_EVENT_HUB_MAX_BYTES_PER_READ: i64 = 64 * 1024 * 1024;
/// The most bytes one fetch asks for.
pub const CLOUD_STREAM_EVENT_HUB_MAX_FETCH_BYTES: i32 = 4 * 1024 * 1024;
/// One event: Event Hubs Standard takes events of at most 1 MB.
pub const CLOUD_STREAM_EVENT_HUB_MAX_EVENT_BYTES: usize = 1024 * 1024;

/// The names the command gives what it makes for a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureCloudStreamNames {
    /// The resource group the namespaces are in.
    pub resource_group: String,
    /// Each region's namespace is this and the region.
    pub namespace_prefix: String,
}

/// The names of a connection's stream (`getAzureCloudStreamNames`).
pub fn azure_cloud_stream_names(connection_id: &str) -> AzureCloudStreamNames {
    let suffix = get_cloud_stream_suffix(connection_id);
    AzureCloudStreamNames {
        resource_group: format!("oneuptime-stream-{suffix}"),
        namespace_prefix: format!("oneuptime-{suffix}-"),
    }
}

/// An Azure region's name as Azure CLI and Resource Manager write it: 4 to 30 lowercase
/// letters and digits, starting with a letter (`isAzureRegion`).
pub fn is_azure_region(value: &str) -> bool {
    (4..=30).contains(&value.len())
        && value
            .bytes()
            .enumerate()
            .all(|(index, byte)| byte.is_ascii_lowercase() || (index > 0 && byte.is_ascii_digit()))
}

/// The region a namespace of this connection's is in, from its name - none for a namespace
/// that is not one of its (`readAzureCloudStreamNamespaceRegion`).
pub fn read_azure_cloud_stream_namespace_region(
    connection_id: &str,
    namespace: &str,
) -> Option<String> {
    let prefix = azure_cloud_stream_names(connection_id).namespace_prefix;
    let name = namespace.trim().to_lowercase();
    let region = name.strip_prefix(&prefix)?;
    is_azure_region(region).then(|| region.to_string())
}

/// An Event Hubs namespace's name as Azure takes it: 6 to 50 letters, digits and hyphens,
/// starting with a letter and ending with a letter or a digit (`isAzureEventHubsNamespace`).
pub fn is_azure_event_hubs_namespace(value: &str) -> bool {
    (6..=50).contains(&value.len())
        && value.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_alphabetic() || (index > 0 && (byte.is_ascii_digit() || byte == b'-'))
        })
        && !value.ends_with('-')
}

/// Where a namespace takes Kafka clients, in the connection's Azure cloud
/// (`getAzureEventHubsHost`).
pub fn azure_event_hubs_host(namespace: &str, us_government: bool) -> Option<String> {
    let suffix = if us_government {
        ".servicebus.usgovcloudapi.net"
    } else {
        ".servicebus.windows.net"
    };
    is_azure_event_hubs_namespace(namespace)
        .then(|| format!("{}{suffix}", namespace.to_lowercase()))
}

/// Namespace -> partition -> the next offset to read.
pub type StreamOffsets = BTreeMap<String, BTreeMap<i32, i64>>;

/// An Azure connection's `streamState` (`AzureCloudStreamState`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AzureCloudStreamState {
    /// The subscription the command put the event hubs in, lowercase.
    pub host_subscription_id: String,
    /// Where each event hub was read to.
    pub offsets: StreamOffsets,
    /// The namespaces the last read had no time for: the next one begins with them.
    pub read_first: Vec<String>,
}

impl AzureCloudStreamState {
    /// As `streamState` keeps it.
    pub fn to_json(&self) -> Value {
        let mut state = json!({
            "hostSubscriptionId": self.host_subscription_id,
            "offsets": offsets_json(&self.offsets),
        });
        if !self.read_first.is_empty() {
            state["readFirst"] = json!(self.read_first);
        }
        state
    }
}

/// Offsets as `streamState` keeps them: partitions by their number as text.
pub fn offsets_json(offsets: &StreamOffsets) -> Value {
    Value::Object(
        offsets
            .iter()
            .map(|(namespace, partitions)| {
                let partitions: Map<String, Value> = partitions
                    .iter()
                    .map(|(partition, offset)| (partition.to_string(), json!(offset)))
                    .collect();
                (namespace.clone(), Value::Object(partitions))
            })
            .collect(),
    )
}

fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The largest integer a JSON number holds exactly, as Node's `Number.isSafeInteger` reads it.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// A connection's `streamState`, or none when it names no subscription
/// (`readAzureCloudStreamState`): offsets of namespaces Azure would not name, of partitions
/// past the most read, or that are not whole numbers are left out.
pub fn read_azure_cloud_stream_state(value: Option<&Value>) -> Option<AzureCloudStreamState> {
    let stored = value?.as_object()?;
    let host_subscription_id = stored
        .get("hostSubscriptionId")
        .and_then(Value::as_str)
        .filter(|id| is_uuid(id))?
        .to_lowercase();
    let mut offsets = StreamOffsets::new();
    if let Some(raw) = stored.get("offsets").and_then(Value::as_object) {
        for (namespace, partitions) in raw.iter().take(AZURE_CLOUD_STREAM_MAX_NAMESPACES) {
            let Some(partitions) = partitions
                .as_object()
                .filter(|_| is_azure_event_hubs_namespace(namespace))
            else {
                continue;
            };
            let mut read = BTreeMap::new();
            for (partition, offset) in partitions
                .iter()
                .take(usize::try_from(AZURE_CLOUD_STREAM_MAX_PARTITIONS).unwrap_or(32))
            {
                let Ok(index) = partition.parse::<i32>() else {
                    continue;
                };
                // A number as JSON writes it, whole: 12, never 12.5, "12" or 1e400.
                let offset = offset
                    .as_i64()
                    .or_else(|| {
                        offset
                            .as_f64()
                            .filter(|value| value.fract() == 0.0 && value.abs() < 9.0e15)
                            .map(|value| value as i64)
                    })
                    .filter(|offset| (0..=MAX_SAFE_INTEGER).contains(offset));
                if index >= 0 && index.to_string() == *partition {
                    if let Some(offset) = offset {
                        read.insert(index, offset);
                    }
                }
            }
            offsets.insert(namespace.clone(), read);
        }
    }
    let read_first = stored
        .get("readFirst")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_str)
        .filter(|namespace| is_azure_event_hubs_namespace(namespace))
        .take(AZURE_CLOUD_STREAM_MAX_NAMESPACES)
        .map(str::to_string)
        .collect();
    Some(AzureCloudStreamState {
        host_subscription_id,
        offsets,
        read_first,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONNECTION: &str = "8f3c2a1b-0d4e-4f5a-9b6c-7d8e9f0a1b2c";

    #[test]
    fn a_connections_names_and_namespaces_are_read_back_to_their_region() {
        let names = azure_cloud_stream_names(CONNECTION);
        assert_eq!(names.resource_group, "oneuptime-stream-8f3c2a1b");
        assert_eq!(names.namespace_prefix, "oneuptime-8f3c2a1b-");
        assert_eq!(
            read_azure_cloud_stream_namespace_region(CONNECTION, "OneUptime-8f3c2a1b-WestEurope"),
            Some("westeurope".to_string())
        );
        assert_eq!(
            read_azure_cloud_stream_namespace_region(CONNECTION, "oneuptime-00000000-westeurope"),
            None
        );
        assert_eq!(
            read_azure_cloud_stream_namespace_region(CONNECTION, "oneuptime-8f3c2a1b-2east"),
            None
        );
        assert!(is_azure_region("australiacentral2"));
        assert!(!is_azure_region("us-east"));
    }

    #[test]
    fn a_namespaces_host_is_in_its_cloud() {
        assert_eq!(
            azure_event_hubs_host("OneUptime-8f3c2a1b-eastus", false).as_deref(),
            Some("oneuptime-8f3c2a1b-eastus.servicebus.windows.net")
        );
        assert_eq!(
            azure_event_hubs_host("oneuptime-8f3c2a1b-usgovvirginia", true).as_deref(),
            Some("oneuptime-8f3c2a1b-usgovvirginia.servicebus.usgovcloudapi.net")
        );
        assert_eq!(azure_event_hubs_host("evil.example.com/x", false), None);
        assert_eq!(azure_event_hubs_host("ends-with-", false), None);
        assert_eq!(azure_event_hubs_host("1starts", false), None);
    }

    #[test]
    fn stream_state_keeps_only_offsets_it_can_trust() -> Result<(), String> {
        let state = read_azure_cloud_stream_state(Some(&json!({
            "hostSubscriptionId": "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE",
            "offsets": {
                "oneuptime-8f3c2a1b-eastus": {"0": 12, "1": 7.5, "01": 3, "-1": 4, "2": -1, "3": "9"},
                "not a namespace!": {"0": 1}
            },
            "readFirst": ["oneuptime-8f3c2a1b-westus", "not a namespace!", 7]
        })));
        let state = state.ok_or("the state was not read")?;
        assert_eq!(
            state.host_subscription_id,
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
        );
        assert_eq!(
            state.offsets,
            BTreeMap::from([(
                "oneuptime-8f3c2a1b-eastus".to_string(),
                BTreeMap::from([(0, 12)])
            )])
        );
        assert_eq!(
            state.to_json(),
            json!({
                "hostSubscriptionId": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
                "offsets": {"oneuptime-8f3c2a1b-eastus": {"0": 12}},
                "readFirst": ["oneuptime-8f3c2a1b-westus"]
            })
        );
        assert_eq!(
            read_azure_cloud_stream_state(Some(&json!({"hostSubscriptionId": "nope"}))),
            None
        );
        assert_eq!(read_azure_cloud_stream_state(None), None);
        Ok(())
    }
}
