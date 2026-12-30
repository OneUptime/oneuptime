//! A deprecated metric stays read for what still reads it (#9739's gap, Node's
//! `Utils/Metrics/RetiredCloudMetricReads`).
//!
//! A monitor or a dashboard's chart the moves could not move yet keeps its query of Cosmos
//! DB's ServerSideLatency or Pub/Sub's `send_message_operation_count`, and would read nothing
//! new. So a connection keeps reading a deprecated metric, but only of the resources
//! something still reads it of, until that is moved (`Cloud:MoveOffRetiredCloudMetrics`, every
//! hour):
//!
//! - Cosmos DB: ServerSideLatency as the read wrote it before (`azure_serversidelatency_average`:
//!   its primary aggregation, a minute at a time), in the account's own metrics call. A query
//!   of another aggregation read what a collector wrote, never the connection: nothing is read
//!   for it.
//! - Pub/Sub: `send_message_operation_count` as a rate a second, a series per response code,
//!   in a call narrowed to the topic's own series.
//!
//! Each is handed to the connector as an added metric ([`CloudAddedMetric`]) - of the one
//! resource a query's filter names, else of every resource of its type - never stored on the
//! connection. Pure: the queries are found by the caller ([`super::project_reads`]).

use super::moves::{RetiredCloudMetric, RetiredCloudMetricQuery, PUBSUB_PUBLISH_OPERATIONS_METRIC};
use crate::cloud_connections::{get_cloud_added_metric_key, CloudAddedMetric};
use ou_model_hooks::js;
use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

/// A Cosmos DB account's resource type (`COSMOS_DB_ACCOUNT_TYPE`).
pub const COSMOS_DB_ACCOUNT_TYPE: &str = "Microsoft.DocumentDB/databaseAccounts";
/// A Pub/Sub topic's resource type (`PUBSUB_TOPIC_TYPE`).
pub const PUBSUB_TOPIC_TYPE: &str = "pubsub_topic";

/// Azure Monitor's name for the latency Microsoft retires (`COSMOS_SERVER_SIDE_LATENCY_NAME`).
pub const COSMOS_SERVER_SIDE_LATENCY_NAME: &str = "ServerSideLatency";
/// How the read asked for it (`COSMOS_SERVER_SIDE_LATENCY_AGGREGATION`).
pub const COSMOS_SERVER_SIDE_LATENCY_AGGREGATION: &str = "Average";
/// `COSMOS_SERVER_SIDE_LATENCY_GRAIN`.
pub const COSMOS_SERVER_SIDE_LATENCY_GRAIN: &str = "PT1M";
/// `COSMOS_SERVER_SIDE_LATENCY_UNIT`.
pub const COSMOS_SERVER_SIDE_LATENCY_UNIT: &str = "MilliSeconds";
/// What the read stored it under: the only name a query of it got the connection's points by
/// (`COSMOS_SERVER_SIDE_LATENCY_READ_NAME`).
pub const COSMOS_SERVER_SIDE_LATENCY_READ_NAME: &str = "azure_serversidelatency_average";

/// How the read asked for Pub/Sub's publish operations: a rate a second
/// (`PUBSUB_PUBLISH_OPERATIONS_ALIGNER`).
pub const PUBSUB_PUBLISH_OPERATIONS_ALIGNER: &str = "ALIGN_RATE";
/// `PUBSUB_PUBLISH_OPERATIONS_UNIT`.
pub const PUBSUB_PUBLISH_OPERATIONS_UNIT: &str = "1/s";

/// When the reads were made: a fixed date, so an unchanged set reads the same
/// (`RETIRED_READ_ADDED_AT`).
const RETIRED_READ_ADDED_AT: &str = "2026-11-19T00:00:00.000Z";

/// `CloudAddedMetricScope.Resource`, `CloudAddedMetricScope.Type`.
const RESOURCE_SCOPE: &str = "resource";
const TYPE_SCOPE: &str = "type";

/// `CloudProvider.Azure`, `CloudProvider.GCP`.
const AZURE: &str = "azure";
const GCP: &str = "gcp";

/// A query's filter as the metric store matches it, every value text (`readTextAttributes`,
/// the moves' `readPlainAttributes`): none for one with any other value (an operator, a list),
/// which names no one resource; empty for no filter.
pub fn read_text_attributes(attributes: &Value) -> Option<BTreeMap<String, String>> {
    match attributes {
        Value::Null => Some(BTreeMap::new()),
        Value::Object(attributes) => attributes
            .iter()
            .map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
            .collect(),
        _ => None,
    }
}

/// The one resource of `resource_type` a query's filter names, or none when it names none
/// (`findNamedResource`).
fn find_named_resource(
    query: &RetiredCloudMetricQuery,
    resource_type: &str,
) -> Option<MonitoredResource> {
    let attributes = read_text_attributes(&query.attributes)?;
    if attributes.is_empty() {
        return None;
    }
    MonitoredResource::of(&query.metric_name, &attributes)
        .filter(|resource| resource.resource_type.to_lowercase() == resource_type.to_lowercase())
}

/// An added metric with its key (`withKey`).
fn with_key(mut metric: CloudAddedMetric) -> CloudAddedMetric {
    metric.key = get_cloud_added_metric_key(
        &metric.scope,
        &metric.resource_type,
        metric.cloud_resource_id.as_deref(),
        metric.namespace.as_deref(),
        &metric.name,
    );
    metric
}

/// An added metric of no resource yet, of `provider`.
fn added_metric(
    provider: &str,
    resource_type: &str,
    name: &str,
    aggregation: &str,
) -> CloudAddedMetric {
    CloudAddedMetric {
        key: String::new(),
        provider: provider.to_string(),
        scope: TYPE_SCOPE.to_string(),
        resource_type: resource_type.to_string(),
        cloud_resource_id: None,
        azure_resource_id: None,
        account_id: None,
        region: None,
        dimensions: None,
        resource_labels: None,
        namespace: None,
        name: name.to_string(),
        aggregation: aggregation.to_string(),
        grain: None,
        unit: String::new(),
        split_by: None,
        resource_label_keys: None,
        added_at: RETIRED_READ_ADDED_AT.to_string(),
        added_by_user_id: None,
    }
}

/// `getCosmosRead`.
fn cosmos_read(query: &RetiredCloudMetricQuery) -> Option<CloudAddedMetric> {
    if js::trim(&query.metric_name).to_lowercase() != COSMOS_SERVER_SIDE_LATENCY_READ_NAME {
        return None;
    }
    let mut read = added_metric(
        AZURE,
        COSMOS_DB_ACCOUNT_TYPE,
        COSMOS_SERVER_SIDE_LATENCY_NAME,
        COSMOS_SERVER_SIDE_LATENCY_AGGREGATION,
    );
    read.grain = Some(COSMOS_SERVER_SIDE_LATENCY_GRAIN.to_string());
    read.unit = COSMOS_SERVER_SIDE_LATENCY_UNIT.to_string();
    if let Some(resource) = find_named_resource(query, COSMOS_DB_ACCOUNT_TYPE) {
        read.scope = RESOURCE_SCOPE.to_string();
        read.cloud_resource_id = Some(resource.identifier());
        read.azure_resource_id = Some(resource.provider_resource_id.clone());
    }
    Some(with_key(read))
}

/// `getPubSubRead`.
fn pub_sub_read(query: &RetiredCloudMetricQuery) -> CloudAddedMetric {
    let mut read = added_metric(
        GCP,
        PUBSUB_TOPIC_TYPE,
        PUBSUB_PUBLISH_OPERATIONS_METRIC,
        PUBSUB_PUBLISH_OPERATIONS_ALIGNER,
    );
    read.unit = PUBSUB_PUBLISH_OPERATIONS_UNIT.to_string();
    if let Some(resource) = find_named_resource(query, PUBSUB_TOPIC_TYPE) {
        // The topic's identifying labels, as its own series carry them: project_id, topic_id.
        let labels: BTreeMap<String, String> = resource
            .telemetry_attributes
            .iter()
            .filter_map(|(key, value)| {
                let label = key.strip_prefix("resource.")?;
                (!label.contains('.')).then(|| (label.to_string(), js::to_string(value)))
            })
            .collect();
        read.scope = RESOURCE_SCOPE.to_string();
        read.cloud_resource_id = Some(resource.identifier());
        read.account_id = Some(resource.account_id.clone());
        read.resource_labels = Some(labels);
    }
    with_key(read)
}

/// What keeps one query of a deprecated metric read (`getRetiredCloudMetricRead`): its
/// metric, of the resource its filter names or of every resource of its type. None for a
/// query the connection never wrote the points of.
pub fn get_retired_cloud_metric_read(query: &RetiredCloudMetricQuery) -> Option<CloudAddedMetric> {
    match query.metric {
        RetiredCloudMetric::CosmosServerSideLatency => cosmos_read(query),
        RetiredCloudMetric::PubSubPublishOperations => Some(pub_sub_read(query)),
    }
}

/// What keeps every one of the queries read, each once (`getRetiredCloudMetricReads`): a
/// resource's read is left out where its type's is there too, which reads it already.
pub fn get_retired_cloud_metric_reads(
    queries: &[RetiredCloudMetricQuery],
) -> Vec<CloudAddedMetric> {
    let mut reads: Vec<CloudAddedMetric> = Vec::new();
    let mut keys: HashSet<String> = HashSet::new();
    for read in queries.iter().filter_map(get_retired_cloud_metric_read) {
        if keys.insert(read.key.clone()) {
            reads.push(read);
        }
    }
    let of_type =
        |read: &CloudAddedMetric| format!("{}|{}|{}", read.provider, read.resource_type, read.name);
    let type_wide: HashSet<String> = reads
        .iter()
        .filter(|read| read.scope == TYPE_SCOPE)
        .map(of_type)
        .collect();
    reads
        .into_iter()
        .filter(|read| read.scope == TYPE_SCOPE || !type_wide.contains(&of_type(read)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const COSMOS_ID: &str = "/subscriptions/3f2b8c1e-5a6d-4e7f-9a0b-1c2d3e4f5a6b/resourceGroups/rg-prod/providers/Microsoft.DocumentDB/databaseAccounts/orders-db";
    const OTHER_COSMOS_ID: &str = "/subscriptions/3f2b8c1e-5a6d-4e7f-9a0b-1c2d3e4f5a6b/resourceGroups/rg-prod/providers/Microsoft.DocumentDB/databaseAccounts/carts-db";

    fn topic() -> Value {
        json!({
            "resource.gcp.resource_type": "pubsub_topic",
            "resource.project_id": "shop-prod",
            "resource.topic_id": "orders",
        })
    }

    fn cosmos(metric_name: &str, attributes: Value) -> RetiredCloudMetricQuery {
        RetiredCloudMetricQuery {
            metric: RetiredCloudMetric::CosmosServerSideLatency,
            metric_variable: Some("a".to_string()),
            metric_name: metric_name.to_string(),
            attributes,
        }
    }

    fn pub_sub(attributes: Value) -> RetiredCloudMetricQuery {
        RetiredCloudMetricQuery {
            metric: RetiredCloudMetric::PubSubPublishOperations,
            metric_variable: Some("a".to_string()),
            metric_name: PUBSUB_PUBLISH_OPERATIONS_METRIC.to_string(),
            attributes,
        }
    }

    fn identifier_of(attributes: &Value) -> Option<String> {
        let attributes = read_text_attributes(attributes)?;
        MonitoredResource::of("x", &attributes).map(|resource| resource.identifier())
    }

    #[test]
    fn a_cosmos_db_account_s_latency_is_read_of_the_account_its_filter_names() {
        let attributes = json!({ "azuremonitor.resource_id": COSMOS_ID });
        let identifier = identifier_of(&attributes);
        assert!(identifier.is_some());
        let read = get_retired_cloud_metric_read(&cosmos(
            COSMOS_SERVER_SIDE_LATENCY_READ_NAME,
            attributes,
        ));
        let mut expected = added_metric(
            "azure",
            COSMOS_DB_ACCOUNT_TYPE,
            "ServerSideLatency",
            "Average",
        );
        expected.scope = "resource".to_string();
        expected.grain = Some("PT1M".to_string());
        expected.unit = "MilliSeconds".to_string();
        expected.cloud_resource_id = identifier.clone();
        expected.azure_resource_id = Some(COSMOS_ID.to_string());
        expected.key = get_cloud_added_metric_key(
            "resource",
            COSMOS_DB_ACCOUNT_TYPE,
            identifier.as_deref(),
            None,
            "ServerSideLatency",
        );
        assert_eq!(read, Some(expected));
    }

    #[test]
    fn every_account_s_for_a_query_of_every_account_or_of_a_filter_that_names_none() {
        for attributes in [
            Value::Null,
            json!({}),
            json!({ "resource.azuremonitor.subscription_id": "3f2b8c1e" }),
            json!({ "azuremonitor.resource_id": { "operator": "!=", "value": COSMOS_ID } }),
            json!({ "azuremonitor.resource_id": "not an id" }),
            // A resource of another type is no account.
            json!({ "azuremonitor.resource_id": "/subscriptions/3f2b8c1e-5a6d-4e7f-9a0b-1c2d3e4f5a6b/resourceGroups/rg-prod/providers/Microsoft.Web/sites/shop" }),
        ] {
            let read = get_retired_cloud_metric_read(&cosmos(
                COSMOS_SERVER_SIDE_LATENCY_READ_NAME,
                attributes.clone(),
            ));
            assert_eq!(
                read.as_ref().map(|read| read.scope.as_str()),
                Some("type"),
                "{attributes}"
            );
            assert_eq!(
                read.as_ref().map(|read| read.resource_type.as_str()),
                Some(COSMOS_DB_ACCOUNT_TYPE)
            );
            assert_eq!(
                read.as_ref()
                    .and_then(|read| read.azure_resource_id.clone()),
                None
            );
            assert_eq!(
                read.as_ref()
                    .and_then(|read| read.cloud_resource_id.clone()),
                None
            );
        }
    }

    #[test]
    fn a_query_of_another_aggregation_is_read_for_by_nothing() {
        let attributes = json!({ "azuremonitor.resource_id": COSMOS_ID });
        for aggregation in ["maximum", "minimum", "total", "count"] {
            assert_eq!(
                get_retired_cloud_metric_read(&cosmos(
                    &format!("azure_serversidelatency_{aggregation}"),
                    attributes.clone()
                )),
                None
            );
        }
        assert_eq!(
            get_retired_cloud_metric_read(&cosmos(" Azure_ServerSideLatency_Average ", attributes))
                .map(|read| read.name),
            Some("ServerSideLatency".to_string())
        );
    }

    #[test]
    fn a_pub_sub_topic_s_publish_operations_are_read_of_the_topic_its_filter_names() {
        let identifier = identifier_of(&topic());
        assert!(identifier.is_some());
        let mut expected = added_metric(
            "gcp",
            "pubsub_topic",
            "pubsub.googleapis.com/topic/send_message_operation_count",
            "ALIGN_RATE",
        );
        expected.scope = "resource".to_string();
        expected.unit = "1/s".to_string();
        expected.cloud_resource_id = identifier.clone();
        expected.account_id = Some("shop-prod".to_string());
        expected.resource_labels = Some(BTreeMap::from([
            ("project_id".to_string(), "shop-prod".to_string()),
            ("topic_id".to_string(), "orders".to_string()),
        ]));
        expected.key = get_cloud_added_metric_key(
            "resource",
            PUBSUB_TOPIC_TYPE,
            identifier.as_deref(),
            None,
            PUBSUB_PUBLISH_OPERATIONS_METRIC,
        );
        assert_eq!(
            get_retired_cloud_metric_read(&pub_sub(topic())),
            Some(expected)
        );

        // A topic's query split by response code keeps every response code's series.
        let mut one_code = topic();
        one_code["response_code"] = json!("success");
        let read = get_retired_cloud_metric_read(&pub_sub(one_code));
        assert_eq!(
            read.as_ref().map(|read| read.scope.as_str()),
            Some("resource")
        );
        assert_eq!(
            read.and_then(|read| read.resource_labels)
                .map(|labels| labels.into_iter().collect::<Vec<_>>()),
            Some(vec![
                ("project_id".to_string(), "shop-prod".to_string()),
                ("topic_id".to_string(), "orders".to_string()),
            ])
        );
    }

    #[test]
    fn every_topic_s_for_a_query_of_every_topic_or_of_one_it_cannot_name() {
        let mut not_text = topic();
        not_text["resource.topic_id"] = json!({ "operator": "=~" });
        for attributes in [
            Value::Null,
            json!({}),
            json!({ "resource.topic_id": "orders" }),
            not_text,
            json!({ "response_code": "success" }),
        ] {
            let read = get_retired_cloud_metric_read(&pub_sub(attributes.clone()));
            assert_eq!(
                read.as_ref().map(|read| read.scope.as_str()),
                Some("type"),
                "{attributes}"
            );
            assert_eq!(
                read.as_ref().map(|read| read.resource_type.as_str()),
                Some("pubsub_topic")
            );
            assert_eq!(
                read.as_ref().and_then(|read| read.resource_labels.clone()),
                None
            );
            assert_eq!(read.as_ref().and_then(|read| read.account_id.clone()), None);
        }
    }

    #[test]
    fn every_query_is_read_once_and_a_type_s_read_covers_its_resources_own() {
        let account = |id: &str| json!({ "azuremonitor.resource_id": id });
        let reads = get_retired_cloud_metric_reads(&[
            cosmos(COSMOS_SERVER_SIDE_LATENCY_READ_NAME, account(COSMOS_ID)),
            cosmos(COSMOS_SERVER_SIDE_LATENCY_READ_NAME, account(COSMOS_ID)),
            cosmos(
                COSMOS_SERVER_SIDE_LATENCY_READ_NAME,
                account(OTHER_COSMOS_ID),
            ),
            pub_sub(topic()),
            pub_sub(topic()),
        ]);
        let described: Vec<String> = reads
            .iter()
            .map(|read| {
                format!(
                    "{}|{}|{}",
                    read.provider,
                    read.scope,
                    read.azure_resource_id.clone().unwrap_or_else(|| read
                        .resource_labels
                        .as_ref()
                        .and_then(|labels| labels.get("topic_id").cloned())
                        .unwrap_or_default())
                )
            })
            .collect();
        assert_eq!(
            described,
            vec![
                format!("azure|resource|{COSMOS_ID}"),
                format!("azure|resource|{OTHER_COSMOS_ID}"),
                "gcp|resource|orders".to_string(),
            ]
        );

        let reads = get_retired_cloud_metric_reads(&[
            pub_sub(topic()),
            cosmos(COSMOS_SERVER_SIDE_LATENCY_READ_NAME, account(COSMOS_ID)),
            pub_sub(json!({})),
        ]);
        assert_eq!(
            reads
                .iter()
                .map(|read| format!("{}|{}", read.provider, read.scope))
                .collect::<Vec<_>>(),
            vec!["azure|resource", "gcp|type"]
        );

        assert!(get_retired_cloud_metric_reads(&[]).is_empty());
        assert!(get_retired_cloud_metric_reads(&[cosmos(
            "azure_serversidelatency_maximum",
            Value::Null
        )])
        .is_empty());

        // The same queries make the same reads, keys and all.
        let queries = [
            cosmos(COSMOS_SERVER_SIDE_LATENCY_READ_NAME, Value::Null),
            pub_sub(topic()),
        ];
        assert_eq!(
            get_retired_cloud_metric_reads(&queries),
            get_retired_cloud_metric_reads(&queries)
        );
    }

    #[test]
    fn a_filter_of_text_values_reads_and_any_other_does_not() {
        assert_eq!(
            read_text_attributes(&json!({ "a": "1", "b": "2" })),
            Some(BTreeMap::from([
                ("a".to_string(), "1".to_string()),
                ("b".to_string(), "2".to_string()),
            ]))
        );
        assert_eq!(read_text_attributes(&Value::Null), Some(BTreeMap::new()));
        assert_eq!(read_text_attributes(&json!({ "a": 1 })), None);
        assert_eq!(read_text_attributes(&json!(["a"])), None);
        assert_eq!(read_text_attributes(&json!("a")), None);
        assert_eq!(read_text_attributes(&json!("")), None);
    }
}
