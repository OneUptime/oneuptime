//! The metrics of a cloud resource that are the sum of its parts
//! (`CloudResourceMetricAggregation.ts`): a Service Bus or Event Hubs namespace, or a container
//! app, reports some of its metrics once for each of its parts - its queues, its event hubs, its
//! status code categories - so its own number is their sum, not their average.

use serde_json::{Map, Value};

/// The attribute that names an Azure resource by its id (`AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE`).
const RESOURCE_ID_ATTRIBUTE: &str = "azuremonitor.resource_id";

/// The stored aggregations of a count for each period, and of an amount held at a moment, that
/// add up across a resource's parts.
const COUNT_AGGREGATIONS: [&str; 2] = ["total", "count"];
const AMOUNT_AGGREGATIONS: [&str; 4] = ["average", "minimum", "maximum", "total"];

/// A kind of resource whose metrics add up across its parts (`SUMMED_AZURE_METRICS`).
#[derive(Debug, PartialEq, Eq)]
pub struct SummedType {
    /// Its ARM type, and what the dashboard calls it.
    arm_type: &'static str,
    pub label: &'static str,
    /// Its parts: after "once per", after "the average", and after "its".
    pub each: &'static str,
    pub one: &'static str,
    pub all: &'static str,
    counts: &'static [&'static str],
    amounts: &'static [&'static str],
}

static SUMMED_TYPES: [SummedType; 3] = [
    SummedType {
        arm_type: "Microsoft.ServiceBus/namespaces",
        label: "Service Bus Namespace",
        each: "queue and topic",
        one: "queue",
        all: "queues and topics",
        counts: &[
            "IncomingMessages",
            "OutgoingMessages",
            "CompleteMessage",
            "AbandonMessage",
            "IncomingRequests",
            "SuccessfulRequests",
            "ServerErrors",
            "UserErrors",
            "ThrottledRequests",
            "IncomingBytes",
            "OutgoingBytes",
            "ConnectionsOpened",
            "ConnectionsClosed",
        ],
        amounts: &[
            "ActiveMessages",
            "DeadletteredMessages",
            "ScheduledMessages",
            "Messages",
            "Size",
        ],
    },
    SummedType {
        arm_type: "Microsoft.EventHub/namespaces",
        label: "Event Hubs Namespace",
        each: "event hub",
        one: "event hub",
        all: "event hubs",
        counts: &[
            "IncomingMessages",
            "OutgoingMessages",
            "IncomingRequests",
            "SuccessfulRequests",
            "ServerErrors",
            "UserErrors",
            "QuotaExceededErrors",
            "ThrottledRequests",
            "IncomingBytes",
            "OutgoingBytes",
            "CapturedMessages",
            "CapturedBytes",
            "ConnectionsOpened",
            "ConnectionsClosed",
        ],
        amounts: &["Size", "CaptureBacklog"],
    },
    SummedType {
        arm_type: "Microsoft.App/containerApps",
        label: "Container App",
        each: "status code category",
        one: "status code category",
        all: "status code categories",
        counts: &["Requests"],
        amounts: &[],
    },
];

impl SummedType {
    /// Whether the parts' readings of `metric` add up (`getCloudResourceMetricAggregation`): a
    /// count for a period always does, an amount held only while it is read minute by minute.
    pub fn adds_up(&self, metric: &str, is_read_by_the_minute: bool) -> bool {
        let stored = metric.trim().to_lowercase();
        let is_one_of = |metrics: &[&str], aggregations: &[&str]| {
            metrics.iter().any(|name| {
                aggregations.iter().any(|aggregation| {
                    stored == format!("azure_{name}_{aggregation}").to_lowercase()
                })
            })
        };
        is_one_of(self.counts, &COUNT_AGGREGATIONS)
            || (is_read_by_the_minute && is_one_of(self.amounts, &AMOUNT_AGGREGATIONS))
    }
}

/// An Azure resource's ARM type and name, from its id (`parseAzureResourceId`).
fn parse_resource_id(id: &str) -> Option<(String, String)> {
    let segments: Vec<&str> = id.trim().split('/').filter(|s| !s.is_empty()).collect();
    if !segments.first()?.eq_ignore_ascii_case("subscriptions") || segments.len() < 2 {
        return None;
    }
    // The last `providers`: an extension resource's own provider.
    let providers = segments
        .iter()
        .enumerate()
        .skip(2)
        .filter(|(_, segment)| segment.eq_ignore_ascii_case("providers"))
        .map(|(at, _)| at)
        .next_back()?;
    let namespace = segments.get(providers + 1)?;
    let pairs = segments.get(providers + 2..)?;
    if pairs.len() < 2 || pairs.len() % 2 != 0 {
        return None;
    }
    let types: Vec<&str> = pairs.iter().step_by(2).copied().collect();
    let names: Vec<&str> = pairs.iter().skip(1).step_by(2).copied().collect();
    Some((format!("{namespace}/{}", types.join("/")), names.join("/")))
}

/// The resource whose id the attributes of a query name, with its own name, when it is of a kind
/// whose metrics add up across its parts.
pub fn summed_resource(
    attributes: Option<&Map<String, Value>>,
) -> Option<(&'static SummedType, String)> {
    let id = attributes?.get(RESOURCE_ID_ATTRIBUTE)?.as_str()?;
    let (arm_type, name) = parse_resource_id(id)?;
    SUMMED_TYPES
        .iter()
        .find(|summed| summed.arm_type.eq_ignore_ascii_case(&arm_type))
        .map(|summed| (summed, name))
}
