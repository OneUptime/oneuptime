//! Live ClickHouse tests of what a collector delivered lately (Node's
//! `CloudCollectorQueuesReader.findCollectorMessagingQueues`, #14927): one grouped count over the
//! stored metrics a read wrote split series of, of the series that carry no cloud connection's
//! id - what a collector sent, never what a connection's read or stream did.

use chrono::{DateTime, Duration, Utc};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_domain_core::cloud_reads::collector_queues::{
    find_collector_queues, namespace_series_key, queue_series_key, MessagingQueueSeries,
};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use std::collections::HashSet;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SERVICE_BUS: &str = "Microsoft.ServiceBus/namespaces";
const INCOMING: &str = "azure_incomingmessages_total";
const ACTIVE: &str = "azure_activemessages_average";

/// A point of `name`, `minutes_ago`, with these attributes, of `project_id`.
fn point(project_id: Uuid, name: &str, minutes_ago: i64, attributes: Value) -> String {
    let at = Utc::now() - Duration::minutes(minutes_ago);
    let keys: Vec<String> = attributes
        .as_object()
        .map(|attributes| attributes.keys().cloned().collect())
        .unwrap_or_default();
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
        "projectId": project_id.to_string(),
        "primaryEntityId": "",
        "primaryEntityType": "CloudResource",
        "name": name,
        "metricPointType": "Gauge",
        "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
        "timeUnixNano": u64::try_from(at.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
        "attributes": attributes,
        "attributeKeys": keys,
        "value": 3.0,
        "retentionDate": (at + Duration::days(30)).format("%Y-%m-%d %H:%M:%S").to_string(),
    })
    .to_string()
}

async fn insert(clickhouse: &ClickHouseClient, rows: &[String]) -> TestResult {
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", rows.join("\n").as_bytes())
        .await?;
    Ok(())
}

fn queue(metric_name: &str, namespace: &str, entity: &str) -> String {
    queue_series_key(&MessagingQueueSeries {
        metric_name: metric_name.to_string(),
        resource_type: SERVICE_BUS.to_string(),
        namespace: namespace.to_string(),
        entity: entity.to_string(),
    })
}

fn window() -> (DateTime<Utc>, DateTime<Utc>) {
    let now = Utc::now();
    (now - Duration::minutes(30), now)
}

#[tokio::test]
async fn each_queue_s_metric_a_collector_delivered_in_the_half_hour_and_nothing_a_connection_did(
) -> TestResult {
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let project_id = Uuid::new_v4();
    let other_project = Uuid::new_v4();
    let entity = |namespace: &str, entity: &str| json!({ "type": SERVICE_BUS, "name": namespace, "metadata_entityname": entity });
    insert(
        &clickhouse,
        &[
            // A collector's queues, in either spelling of the entity.
            point(project_id, INCOMING, 5, entity("sb-orders", "orders")),
            point(project_id, INCOMING, 6, entity("sb-orders", "orders")),
            point(
                project_id,
                INCOMING,
                5,
                json!({ "type": SERVICE_BUS, "name": "sb-orders", "metadata_EntityName": "Invoices" }),
            ),
            // The namespace's own total of a metric, split by no queue.
            point(project_id, ACTIVE, 5, json!({ "type": SERVICE_BUS, "name": "sb-orders" })),
            // What a connection's read wrote: not a collector's.
            point(
                project_id,
                INCOMING,
                5,
                json!({ "type": SERVICE_BUS, "name": "sb-orders", "metadata_entityname": "refunds",
                        "resource.oneuptime.cloud.connection.id": Uuid::new_v4().to_string() }),
            ),
            // Older than the half hour, another project's, and a metric not asked about.
            point(project_id, INCOMING, 45, entity("sb-orders", "returns")),
            point(other_project, INCOMING, 5, entity("sb-orders", "carts")),
            point(project_id, "azure_deadletteredmessages_average", 5, entity("sb-orders", "orders")),
        ],
    )
    .await?;
    let (since, until) = window();
    let found = find_collector_queues(
        &clickhouse,
        project_id,
        &[INCOMING.to_string(), ACTIVE.to_string()],
        since,
        until,
    )
    .await?;
    assert_eq!(
        found.series,
        HashSet::from([
            queue(INCOMING, "sb-orders", "orders"),
            queue(INCOMING, "sb-orders", "invoices"),
        ])
    );
    assert_eq!(
        found.namespace_totals,
        HashSet::from([namespace_series_key(ACTIVE, SERVICE_BUS, "sb-orders")])
    );
    assert!(found.whole_namespaces.is_empty());

    // A project without a collector has no collector's queue; nothing asked, nothing looked up.
    let none = find_collector_queues(
        &clickhouse,
        Uuid::new_v4(),
        &[INCOMING.to_string()],
        since,
        until,
    )
    .await?;
    assert!(none.is_empty());
    let nothing = find_collector_queues(&clickhouse, project_id, &[], since, until).await?;
    assert!(nothing.is_empty());
    Ok(())
}
