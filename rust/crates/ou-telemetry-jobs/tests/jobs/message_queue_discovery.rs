//! `TelemetryEntity:ComputeServiceDependencies`' queue step against a real ClickHouse and
//! PostgreSQL (`discoverMessageQueuesForProject`): messaging spans and broker and client
//! metrics are written as the ingest writes them, the step runs over their window, and the
//! rows it leaves are read back - a queue made for a topic enough spans name and for one its
//! broker reports; nothing made for a quiet topic, a client metric alone, a served, a real
//! user monitoring client's or a temporary destination's spans, or past the budget; a queue
//! that has a row seen, restored when discovery had archived it (never when a person had),
//! and its system refined within its family.

use crate::common::{
    clickhouse_with, deps, unreachable_clickhouse, unreachable_pool, write_unchecked, AnyError,
    TestResult,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::ClickHouseClient;
use ou_message_queues::identity::{build_message_queue_identifier, to_message_queue_identity};
use ou_model_hooks::resource_rules::testing::{ruled, rules_for_every_new, took};
use ou_telemetry_jobs::message_queue_discovery::messaging_metric_projects;
use ou_telemetry_jobs::message_queue_discovery::{
    discover_message_queues, MessageQueueDiscoverySettings, QueueAutoCreateBudget,
};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

const RETENTION_DATE: &str = "2099-01-01 00:00:00";

pub const SETTINGS: MessageQueueDiscoverySettings = MessageQueueDiscoverySettings {
    min_spans: 3,
    auto_create_budget: 500,
};

fn ch_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

pub async fn insert(ch: &ClickHouseClient, table: &str, rows: &[Value]) -> Result<(), AnyError> {
    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    ch.insert_json_each_row_bytes(table, body.as_bytes())
        .await?;
    Ok(())
}

fn attribute_map(attributes: &[(&str, &str)]) -> Map<String, Value> {
    attributes
        .iter()
        .map(|(key, value)| ((*key).to_string(), json!(value)))
        .collect()
}

/// `count` spans of `kind` with `attributes` (the resource's under `resource.`).
pub fn spans(
    project: Uuid,
    at: DateTime<Utc>,
    count: usize,
    kind: &str,
    attributes: &[(&str, &str)],
) -> Vec<Value> {
    let attributes = attribute_map(attributes);
    (0..count)
        .map(|index| {
            json!({
                "projectId": project.to_string(),
                "primaryEntityId": Uuid::new_v4().to_string(),
                "primaryEntityType": "Service",
                "traceId": format!("trace-{index}"),
                "spanId": Uuid::new_v4().simple().to_string(),
                "name": "orders publish",
                "kind": kind,
                "statusCode": 0,
                "startTime": ch_time(at),
                "attributes": attributes,
                "retentionDate": RETENTION_DATE,
            })
        })
        .collect()
}

/// `count` datapoints of the metric `name` with `attributes`.
fn datapoints(
    project: Uuid,
    at: DateTime<Utc>,
    count: usize,
    name: &str,
    attributes: &[(&str, &str)],
) -> Vec<Value> {
    let attributes = attribute_map(attributes);
    (0..count)
        .map(|_| {
            json!({
                "projectId": project.to_string(),
                "primaryEntityId": Uuid::new_v4().to_string(),
                "primaryEntityType": "Service",
                "name": name,
                "time": ch_time(at),
                "value": 3.0,
                "attributes": attributes,
                "retentionDate": RETENTION_DATE,
            })
        })
        .collect()
}

/// A Kafka span's attributes, for a topic on `kafka-1:9092`.
pub fn kafka(topic: &str) -> Vec<(&str, &str)> {
    vec![
        ("messaging.system", "kafka"),
        ("messaging.destination.name", topic),
        ("messaging.operation.type", "send"),
        ("server.address", "kafka-1"),
        ("server.port", "9092"),
    ]
}

fn identifier(system: &str, destination: &str) -> Result<String, AnyError> {
    let identity =
        to_message_queue_identity(system, None, destination).ok_or("the queue has an identity")?;
    Ok(build_message_queue_identifier(&identity).ok_or("the queue has an identifier")?)
}

async fn seed_project(pool: &PgPool) -> Result<Uuid, AnyError> {
    let project = Uuid::new_v4();
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
               VALUES ('{project}', NOW(), NOW(), 1, 'Queues', 'queues-{}')"#,
            &project.simple().to_string()[..8]
        ),
    )
    .await?;
    Ok(project)
}

/// A queue row of the project's own: `extra` names more columns and `values` their values.
async fn seed_queue(
    pool: &PgPool,
    project: Uuid,
    system: &str,
    destination: &str,
    source: &str,
    extra: &str,
    values: &str,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    let queue_identifier = identifier(system, destination)?;
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "MessageQueue" (_id, "createdAt", "updatedAt", version, "projectId", name, slug,
                   "queueIdentifier", "messagingSystem", "destinationName", "discoverySource",
                   "lastSeenAt"{extra})
               VALUES ('{id}', NOW() - INTERVAL '9 days', NOW() - INTERVAL '9 days', 1, '{project}',
                   '{destination}', '{destination}-{short}', '{queue_identifier}', '{system}',
                   '{destination}', '{source}', NOW() - INTERVAL '2 days'{values})"#,
            short = &id.simple().to_string()[..8],
        ),
    )
    .await?;
    Ok(id)
}

pub async fn run(
    deps: &ExecutorDeps,
    ch: &ClickHouseClient,
    project: Uuid,
    now: DateTime<Utc>,
    settings: &MessageQueueDiscoverySettings,
) -> u64 {
    let mut budget = QueueAutoCreateBudget::default();
    discover_message_queues(
        deps,
        ch,
        project,
        now - Duration::minutes(15),
        now + Duration::minutes(1),
        settings,
        &mut budget,
    )
    .await
}

/// A queue's row as discovery leaves it.
#[derive(Debug, PartialEq)]
struct Row {
    destination: String,
    system: String,
    source: Option<String>,
    broker_address: Option<String>,
    archived: bool,
    auto_archived: bool,
    seen_lately: bool,
    broker_seen_at: Option<DateTime<Utc>>,
}

async fn rows(pool: &PgPool, project: Uuid) -> Result<Vec<Row>, AnyError> {
    type Columns = (
        String,
        String,
        Option<String>,
        Option<String>,
        bool,
        bool,
        bool,
        Option<DateTime<Utc>>,
    );
    let rows: Vec<Columns> = sqlx::query_as(
        r#"SELECT "destinationName", "messagingSystem", "discoverySource", "brokerAddress",
                  "isArchived", "autoArchivedAt" IS NOT NULL,
                  COALESCE("lastSeenAt" > NOW() - INTERVAL '1 minute', false),
                  "brokerMetricsLastSeenAt"
           FROM "MessageQueue"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "destinationName", "messagingSystem""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(
                destination,
                system,
                source,
                broker_address,
                archived,
                auto_archived,
                seen_lately,
                broker_seen_at,
            )| Row {
                destination,
                system,
                source,
                broker_address,
                archived,
                auto_archived,
                seen_lately,
                broker_seen_at,
            },
        )
        .collect())
}

fn row(destination: &str, system: &str, source: &str) -> Row {
    Row {
        destination: destination.to_string(),
        system: system.to_string(),
        source: Some(source.to_string()),
        broker_address: None,
        archived: false,
        auto_archived: false,
        seen_lately: true,
        broker_seen_at: None,
    }
}

#[tokio::test]
async fn the_queues_services_use_are_found_made_and_seen_from_spans_and_broker_metrics(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(&["SpanItemV3", "MetricItemV3"]).await?);
    let deps = deps(&pool).with_clickhouse(ch.clone());
    let project = seed_project(&pool).await?;
    let now = Utc::now();
    let a_minute_ago = now - Duration::minutes(1);
    // The broker's newest datapoint, as the row keeps it: to the millisecond.
    let broker_at =
        DateTime::from_timestamp_millis((now - Duration::minutes(2)).timestamp_millis())
            .ok_or("a time")?;

    seed_queue(&pool, project, "kafka", "payments", "manual", "", "").await?;
    seed_queue(
        &pool,
        project,
        "kafka",
        "invoices",
        "traces",
        r#", "isArchived", "archivedAt", "autoArchivedAt""#,
        ", true, NOW() - INTERVAL '1 day', NOW() - INTERVAL '1 day'",
    )
    .await?;
    seed_queue(
        &pool,
        project,
        "kafka",
        "refunds",
        "traces",
        r#", "isArchived", "archivedAt""#,
        ", true, NOW() - INTERVAL '1 day'",
    )
    .await?;
    // An ActiveMQ queue its JMS clients found: the broker's own metrics say which broker.
    seed_queue(&pool, project, "jms", "orders", "traces", "", "").await?;

    let mut written = Vec::new();
    // Three spans name the topic: made, from traces, at the broker the spans name.
    written.extend(spans(
        project,
        a_minute_ago,
        3,
        "SPAN_KIND_PRODUCER",
        &kafka("orders"),
    ));
    // Two do not.
    written.extend(spans(
        project,
        a_minute_ago,
        2,
        "SPAN_KIND_CONSUMER",
        &kafka("quiet"),
    ));
    // A queue that has a row is seen whatever the count; one discovery archived is restored,
    // one a person archived stays archived.
    written.extend(spans(
        project,
        a_minute_ago,
        1,
        "SPAN_KIND_PRODUCER",
        &kafka("payments"),
    ));
    written.extend(spans(
        project,
        a_minute_ago,
        1,
        "SPAN_KIND_CONSUMER",
        &kafka("invoices"),
    ));
    written.extend(spans(
        project,
        a_minute_ago,
        1,
        "SPAN_KIND_CONSUMER",
        &kafka("refunds"),
    ));
    // A served span names no queue.
    written.extend(spans(
        project,
        a_minute_ago,
        5,
        "SPAN_KIND_SERVER",
        &kafka("served"),
    ));
    // A real user monitoring client's spans never add a queue.
    let mut from_a_browser = kafka("browser");
    from_a_browser.push(("resource.oneuptime.rum.client.kind", "web"));
    written.extend(spans(
        project,
        a_minute_ago,
        5,
        "SPAN_KIND_PRODUCER",
        &from_a_browser,
    ));
    // A temporary destination is no queue.
    let mut temporary = kafka("reply-to");
    temporary.push(("messaging.destination.temporary", "true"));
    written.extend(spans(
        project,
        a_minute_ago,
        5,
        "SPAN_KIND_PRODUCER",
        &temporary,
    ));
    insert(&ch, "SpanItemV3", &written).await?;

    let mut points = Vec::new();
    // A broker reporting a queue makes it, with its newest datapoint's time.
    points.extend(datapoints(
        project,
        broker_at,
        1,
        "rabbitmq.message.current",
        &[
            ("resource.rabbitmq.queue.name", "emails"),
            ("resource.rabbitmq.vhost.name", "/"),
            ("state", "ready"),
        ],
    ));
    // An application's client metrics alone never make one.
    points.extend(datapoints(
        project,
        a_minute_ago,
        5,
        "messaging.client.sent.messages",
        &[
            ("messaging.system", "kafka"),
            ("messaging.destination.name", "audit"),
            ("server.address", "kafka-1"),
            ("server.port", "9092"),
        ],
    ));
    // The JMX Scraper's ActiveMQ metrics refine the JMS queue's system.
    points.extend(datapoints(
        project,
        broker_at,
        2,
        "activemq.message.queue.size",
        &[
            ("activemq.broker.name", "localhost"),
            ("activemq.destination.type", "queue"),
            ("messaging.destination.name", "orders"),
        ],
    ));
    insert(&ch, "MetricItemV3", &points).await?;

    assert_eq!(run(&deps, &ch, project, now, &SETTINGS).await, 6);

    let mut emails = row("emails", "rabbitmq", "broker-metrics");
    emails.broker_seen_at = Some(broker_at);
    let mut orders_queue = row("orders", "activemq", "traces");
    orders_queue.broker_seen_at = Some(broker_at);
    // The spans say which broker a queue is on, also of one that had a row without it.
    let on_kafka = |destination, source| Row {
        broker_address: Some("kafka-1:9092".to_string()),
        ..row(destination, "kafka", source)
    };
    let mut refunds = on_kafka("refunds", "traces");
    refunds.archived = true;
    assert_eq!(
        rows(&pool, project).await?,
        vec![
            emails,
            on_kafka("invoices", "traces"),
            orders_queue,
            on_kafka("orders", "traces"),
            on_kafka("payments", "manual"),
            refunds,
        ]
    );

    // Run again: the same rows, none made twice.
    assert_eq!(run(&deps, &ch, project, now, &SETTINGS).await, 6);
    assert_eq!(rows(&pool, project).await?.len(), 6);
    Ok(())
}

#[tokio::test]
async fn discovery_makes_no_queue_past_the_project_s_budget() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(&["SpanItemV3", "MetricItemV3"]).await?);
    let deps = deps(&pool).with_clickhouse(ch.clone());
    let project = seed_project(&pool).await?;
    let now = Utc::now();
    let a_minute_ago = now - Duration::minutes(1);

    // A queue a person added counts for nothing.
    seed_queue(&pool, project, "kafka", "payments", "manual", "", "").await?;
    let mut written = Vec::new();
    written.extend(spans(
        project,
        a_minute_ago,
        5,
        "SPAN_KIND_PRODUCER",
        &kafka("orders"),
    ));
    written.extend(spans(
        project,
        a_minute_ago,
        4,
        "SPAN_KIND_PRODUCER",
        &kafka("shipments"),
    ));
    written.extend(spans(
        project,
        a_minute_ago,
        1,
        "SPAN_KIND_PRODUCER",
        &kafka("payments"),
    ));
    insert(&ch, "SpanItemV3", &written).await?;

    let none = MessageQueueDiscoverySettings {
        auto_create_budget: 0,
        ..SETTINGS
    };
    // Nothing made with no budget, and the queue that has a row still seen.
    assert_eq!(run(&deps, &ch, project, now, &none).await, 1);
    assert_eq!(rows(&pool, project).await?.len(), 1);

    let one = MessageQueueDiscoverySettings {
        auto_create_budget: 1,
        ..SETTINGS
    };
    // The busiest first, then no more.
    assert_eq!(run(&deps, &ch, project, now, &one).await, 2);
    let destinations: Vec<String> = rows(&pool, project)
        .await?
        .into_iter()
        .map(|row| row.destination)
        .collect();
    assert_eq!(destinations, vec!["orders", "payments"]);
    Ok(())
}

/// A queue discovery makes takes its project's label and owner rules, as
/// `MessageQueueService.runCreatedSideEffects` applied them to the queue it made, and records
/// what they add as theirs (#14664).
#[tokio::test]
async fn a_queue_discovery_makes_takes_its_projects_rules() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(&["SpanItemV3", "MetricItemV3"]).await?);
    let deps = deps(&pool).with_clickhouse(ch.clone());
    let project = seed_project(&pool).await?;
    let rules = rules_for_every_new(&pool, &project.to_string(), "MessageQueue").await?;
    let now = Utc::now();
    let written = spans(
        project,
        now - Duration::minutes(1),
        5,
        "SPAN_KIND_PRODUCER",
        &kafka("orders"),
    );
    insert(&ch, "SpanItemV3", &written).await?;

    run(&deps, &ch, project, now, &SETTINGS).await;

    let (queue, assigned): (Uuid, Option<Value>) = sqlx::query_as(
        r#"SELECT _id, "automaticAssignments" FROM "MessageQueue" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ruled(&pool, "MessageQueue", &queue.to_string()).await?,
        took(&rules)
    );
    let assigned = assigned.unwrap_or_default();
    assert_eq!(assigned["labelIds"], json!([rules.label]));
    assert_eq!(assigned["ownerUserIds"], json!([rules.owner]));
    Ok(())
}

#[tokio::test]
async fn message_queue_discovery_handles_unreachable_clickhouse_and_postgres_cleanly() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let bad_ch = unreachable_clickhouse()?;
    let bad_pool = unreachable_pool()?;
    let now = Utc::now();
    let project = Uuid::new_v4();

    // Unreachable ClickHouse returns empty vecs cleanly instead of panicking.
    assert!(
        messaging_metric_projects(&bad_ch, now - Duration::hours(1), now, 10)
            .await
            .is_empty()
    );
    let d_live = deps(&pool).with_clickhouse(bad_ch.clone());
    assert_eq!(run(&d_live, &bad_ch, project, now, &SETTINGS).await, 0);

    // Unreachable Postgres during budget check logs error and creates nothing.
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(&["SpanItemV3", "MetricItemV3"]).await?);
    let written = spans(
        project,
        now - Duration::minutes(1),
        5,
        "SPAN_KIND_PRODUCER",
        &kafka("orders-err"),
    );
    insert(&ch, "SpanItemV3", &written).await?;
    let d_bad = deps(&bad_pool).with_clickhouse(ch.clone());
    assert_eq!(run(&d_bad, &ch, project, now, &SETTINGS).await, 0);

    // BEFORE INSERT trigger on MessageQueue forces row creation error without panicking.
    let live_project = seed_project(&pool).await?;
    insert(
        &ch,
        "SpanItemV3",
        &spans(
            live_project,
            now - Duration::minutes(1),
            5,
            "SPAN_KIND_PRODUCER",
            &kafka("orders-trig"),
        ),
    )
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION fail_mq_insert() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'forced mq insert error'; END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trig_fail_mq_insert
           BEFORE INSERT ON "MessageQueue"
           FOR EACH ROW EXECUTE FUNCTION fail_mq_insert()"#,
    )
    .execute(&pool)
    .await?;
    let d_ok = deps(&pool).with_clickhouse(ch.clone());
    assert_eq!(run(&d_ok, &ch, live_project, now, &SETTINGS).await, 0);
    sqlx::query(r#"DROP TRIGGER trig_fail_mq_insert ON "MessageQueue""#)
        .execute(&pool)
        .await?;

    // Exercise messaging_metric_projects with a real MetricItemV3 broker metric row!
    let pts = datapoints(
        live_project,
        now - Duration::minutes(1),
        2,
        "activemq.message.queue.size",
        &[("messaging.destination.name", "orders-lag")],
    );
    insert(&ch, "MetricItemV3", &pts).await?;
    let found_projects =
        messaging_metric_projects(&ch, now - Duration::minutes(15), now, 100).await;
    assert!(found_projects.contains(&live_project));
    Ok(())
}
