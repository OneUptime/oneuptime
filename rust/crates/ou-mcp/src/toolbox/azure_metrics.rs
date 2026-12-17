//! The aggregation a cloud resource's metric is read with when the caller names none
//! (`CloudResourceMetricAggregation.ts`): a Service Bus or Event Hubs namespace, or a container
//! app, reports some of its metrics once for each of its parts - its queues, its event hubs, its
//! status code categories - so its own number is their sum, not their average.

use serde_json::{Map, Value};

use super::attributes::Interval;
use crate::caller::js_trim;

/// The attribute that names an Azure resource by its id (`AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE`).
const RESOURCE_ID_ATTRIBUTE: &str = "azuremonitor.resource_id";

/// The stored aggregations of a count for each period, and of an amount held at a moment, that
/// add up across a resource's parts.
const COUNT_AGGREGATIONS: [&str; 2] = ["total", "count"];
const AMOUNT_AGGREGATIONS: [&str; 4] = ["average", "minimum", "maximum", "total"];

/// A kind of resource whose metrics add up across its parts (`SUMMED_AZURE_METRICS`).
struct SummedType {
    /// Its ARM type, and what the dashboard calls it.
    arm_type: &'static str,
    label: &'static str,
    /// Its parts: after "once per", after "the average", and after "its".
    each: &'static str,
    one: &'static str,
    all: &'static str,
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

/// How a metric is read, and what an agent is told of it; nothing when there is nothing to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ReadAggregation {
    pub(super) aggregation: String,
    pub(super) explanation: String,
}

/// An Azure resource's ARM type and name, from its id (`parseAzureResourceId`).
fn parse_resource_id(id: &str) -> Option<(String, String)> {
    let segments: Vec<&str> = js_trim(id).split('/').filter(|s| !s.is_empty()).collect();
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

/// Whether the parts' readings of `metric` add up in buckets of `interval`
/// (`getCloudResourceMetricAggregation`): a count for a period always does, an amount held only
/// a minute at a time.
fn adds_up(resource: &SummedType, metric: &str, interval: Interval) -> bool {
    let stored = js_trim(metric).to_lowercase();
    let is_one_of = |metrics: &[&str], aggregations: &[&str]| {
        metrics.iter().any(|name| {
            aggregations
                .iter()
                .any(|aggregation| stored == format!("azure_{name}_{aggregation}").to_lowercase())
        })
    };
    is_one_of(resource.counts, &COUNT_AGGREGATIONS)
        || (interval == Interval::Minute && is_one_of(resource.amounts, &AMOUNT_AGGREGATIONS))
}

/// The aggregation `metric` is read with (`chooseCloudResourceMetricAggregation`): the one asked
/// for, else the sum where the resource the attributes name is its parts' sum, else the average.
pub(super) fn choose_aggregation(
    requested: Option<&str>,
    metric: &str,
    attributes: Option<&Map<String, Value>>,
    interval: Interval,
) -> ReadAggregation {
    let resource = attributes
        .and_then(|attributes| attributes.get(RESOURCE_ID_ATTRIBUTE))
        .and_then(Value::as_str)
        .and_then(parse_resource_id)
        .and_then(|(arm_type, name)| {
            SUMMED_TYPES
                .iter()
                .find(|summed| summed.arm_type.eq_ignore_ascii_case(&arm_type))
                .map(|summed| (summed, name))
        });
    let sums = resource
        .as_ref()
        .is_some_and(|(resource, _)| adds_up(resource, metric, interval));
    let aggregation = requested
        .unwrap_or(if sums { "Sum" } else { "Avg" })
        .to_owned();
    // By the minute, every metric that adds up at all does.
    let Some((resource, name)) =
        resource.filter(|(resource, _)| adds_up(resource, metric, Interval::Minute))
    else {
        return ReadAggregation {
            aggregation,
            explanation: String::new(),
        };
    };
    let subject = format!("the {} {}", resource.label, Value::String(name));
    let parts = format!("{subject}'s {}", resource.all);
    let (each, one) = (resource.each, resource.one);
    let explanation = match (sums, aggregation.as_str(), requested) {
        (true, "Sum", Some(_)) => String::new(),
        (true, "Sum", None) => format!("Read with Sum: {subject} reports {metric} once per {each}, and their Sum is its own total, the number its Metrics tab shows (their Avg would be the average {one})."),
        (true, "Avg", _) => format!("Avg is the average of {parts}, each a series of its own, not {subject}'s own number: its total, the number its Metrics tab shows, is their Sum - read it with aggregationType Sum."),
        (true, other, _) => format!("{other} is taken over {parts}, each a series of its own; {subject}'s own total, the number its Metrics tab shows, is their Sum."),
        (false, "Sum", _) => format!("A Sum in {} intervals adds up several minutes of every one of {parts}: no amount {subject} ever held. Its total is the Sum of a read made by the minute: a shorter window, read as a trend.", interval.name()),
        (false, other, _) => format!("{other} of {parts}: {metric} adds up across them only a minute at a time, and this read's {} intervals hold several minutes of each. For {subject}'s total, read a window short enough to be read by the minute, with aggregationType Sum.", interval.name()),
    };
    ReadAggregation {
        aggregation,
        explanation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NAMESPACE: &str =
        "/subscriptions/s1/resourceGroups/shop/providers/microsoft.servicebus/Namespaces/orders";

    fn choose(
        requested: Option<&str>,
        metric: &str,
        id: Option<&str>,
        interval: Interval,
    ) -> ReadAggregation {
        let attributes =
            id.map(|id| Map::from_iter([(RESOURCE_ID_ATTRIBUTE.to_owned(), json!(id))]));
        choose_aggregation(requested, metric, attributes.as_ref(), interval)
    }

    #[test]
    fn a_namespaces_own_number_is_its_queues_sum() {
        let read = choose(
            None,
            "azure_incomingmessages_total",
            Some(NAMESPACE),
            Interval::Hour,
        );
        assert_eq!(read.aggregation, "Sum");
        assert!(read.explanation.starts_with(
            "Read with Sum: the Service Bus Namespace \"orders\" reports azure_incomingmessages_total once per queue and topic"
        ));
        // An amount held adds up a minute at a time alone.
        let held = "azure_activemessages_average";
        let by_minute = choose(None, held, Some(NAMESPACE), Interval::Minute);
        assert_eq!(by_minute.aggregation, "Sum");
        let by_hour = choose(None, held, Some(NAMESPACE), Interval::Hour);
        assert_eq!(by_hour.aggregation, "Avg");
        assert!(by_hour
            .explanation
            .contains("and this read's Hour intervals hold several minutes of each."));
        let asked = choose(Some("Avg"), held, Some(NAMESPACE), Interval::Minute);
        assert_eq!(asked.aggregation, "Avg");
        assert!(asked
            .explanation
            .ends_with("read it with aggregationType Sum."));
    }

    #[test]
    fn anything_else_is_averaged_without_a_word() {
        let plain = |read: ReadAggregation| (read.aggregation, read.explanation);
        let average = ("Avg".to_owned(), String::new());
        for (metric, id) in [
            ("system.cpu.utilization", None),
            ("azure_incomingmessages_total", None),
            ("azure_cpupercentage_average", Some(NAMESPACE)),
            ("azure_incomingmessages_total", Some("orders")),
            (
                "azure_incomingmessages_total",
                Some("/subscriptions/s1/resourceGroups/shop/providers/Microsoft.Web/sites/api"),
            ),
        ] {
            assert_eq!(
                plain(choose(None, metric, id, Interval::Minute)),
                average,
                "{metric} of {id:?}"
            );
        }
        assert_eq!(
            plain(choose(Some("P95"), "latency", None, Interval::Day)),
            ("P95".to_owned(), String::new())
        );
    }
}
