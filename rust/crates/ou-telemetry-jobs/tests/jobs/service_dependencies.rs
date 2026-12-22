//! `TelemetryEntity:ComputeServiceDependencies`' edges against a real ClickHouse and
//! PostgreSQL: a trace-linked call between two services, a call into a database that reported
//! no span of its own and a call into an HTTP API are edges of the service map, their
//! database and remote nodes keyed, named and described as Node's `ServiceDependencyDiscovery`
//! did (`db.system.name`, `server.address`, `db.namespace`; the server its calls reached).

use crate::common::{clickhouse_with, deps, write_unchecked, AnyError, TestResult};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::ClickHouseClient;
use ou_telemetry_jobs::entity_jobs::compute_service_dependencies;
use ou_telemetry_jobs::service_dependencies::key_for_service;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

const RETENTION_DATE: &str = "2099-01-01 00:00:00";

fn ch_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

async fn insert_spans(ch: &ClickHouseClient, rows: &[Value]) -> Result<(), AnyError> {
    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    ch.insert_json_each_row_bytes("SpanItemV3", body.as_bytes())
        .await?;
    Ok(())
}

/// One span of `service`, as the ingest stores a service's.
struct Span<'a> {
    project: Uuid,
    service: Uuid,
    kind: &'a str,
    trace: &'a str,
    span: &'a str,
    parent: &'a str,
    at: DateTime<Utc>,
    duration_ms: i64,
    attributes: &'a [(&'a str, &'a str)],
}

impl Span<'_> {
    fn row(&self) -> Value {
        let attributes: Map<String, Value> = self
            .attributes
            .iter()
            .map(|(key, value)| ((*key).to_string(), json!(value)))
            .collect();
        json!({
            "projectId": self.project.to_string(),
            "primaryEntityId": self.service.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "traceId": self.trace,
            "spanId": self.span,
            "parentSpanId": self.parent,
            "name": "call",
            "kind": self.kind,
            "statusCode": 0,
            "startTime": ch_time(self.at),
            "durationUnixNano": self.duration_ms * 1_000_000,
            "attributes": attributes,
            "attributeKeys": self.attributes.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
            "retentionDate": RETENTION_DATE,
        })
    }
}

async fn seed(pool: &PgPool) -> Result<(Uuid, Uuid, Uuid), AnyError> {
    let project = Uuid::new_v4();
    let (checkout, payments) = (Uuid::new_v4(), Uuid::new_v4());
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
               VALUES ('{project}', NOW(), NOW(), 1, 'Map', 'map-{}')"#,
            &project.simple().to_string()[..8]
        ),
    )
    .await?;
    for (id, name) in [(checkout, "Checkout"), (payments, "Payments")] {
        write_unchecked(
            pool,
            &format!(
                r#"INSERT INTO "Service" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug")
                   VALUES ('{id}', NOW(), NOW(), 1, '{project}', '{name}', '{}')"#,
                id.simple()
            ),
        )
        .await?;
    }
    Ok((project, checkout, payments))
}

#[tokio::test]
async fn the_map_s_edges_reach_services_databases_and_apis_keyed_as_node_keyed_them() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(&["SpanItemV3", "MetricItemV3"]).await?);
    let deps = deps(&pool).with_clickhouse(ch.clone());
    let (project, checkout, payments) = seed(&pool).await?;
    let at = Utc::now() - Duration::minutes(2);

    let database = [
        ("db.system.name", "PostgreSQL"),
        ("db.namespace", "Orders"),
        ("server.address", "orders-db.example.com"),
        ("server.port", "5432"),
    ];
    let api = [
        ("server.address", "api.stripe.com"),
        ("http.request.method", "POST"),
    ];
    let spans = [
        // Checkout calls Payments, which answers with a span of its own.
        Span {
            project,
            service: checkout,
            kind: "SPAN_KIND_CLIENT",
            trace: "t1",
            span: "c1",
            parent: "",
            at,
            duration_ms: 30,
            attributes: &[("server.address", "payments")],
        },
        Span {
            project,
            service: payments,
            kind: "SPAN_KIND_SERVER",
            trace: "t1",
            span: "p1",
            parent: "c1",
            at,
            duration_ms: 25,
            attributes: &[],
        },
        // A query no span answers, twice.
        Span {
            project,
            service: checkout,
            kind: "SPAN_KIND_CLIENT",
            trace: "t2",
            span: "c2",
            parent: "",
            at,
            duration_ms: 4,
            attributes: &database,
        },
        Span {
            project,
            service: checkout,
            kind: "SPAN_KIND_CLIENT",
            trace: "t3",
            span: "c3",
            parent: "",
            at,
            duration_ms: 6,
            attributes: &database,
        },
        // An HTTP call into an API outside.
        Span {
            project,
            service: checkout,
            kind: "SPAN_KIND_CLIENT",
            trace: "t4",
            span: "c4",
            parent: "",
            at,
            duration_ms: 120,
            attributes: &api,
        },
    ];
    insert_spans(&ch, &spans.iter().map(Span::row).collect::<Vec<_>>()).await?;

    compute_service_dependencies(&deps, &JobDeadline::none()).await?;

    let project_id = project.to_string();
    let checkout_key = key_for_service(&project_id, "Checkout");
    let payments_key = key_for_service(&project_id, "Payments");
    let edges: BTreeMap<(String, String), (i32, i32)> = sqlx::query(
        r#"SELECT "fromEntityKey", "toEntityKey", "callCount", "errorCount"
           FROM "InventoryItemRelationship"
           WHERE "projectId" = $1 AND "relationshipType" = 'depends-on' AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?
    .iter()
    .map(|row| {
        Ok((
            (row.try_get("fromEntityKey")?, row.try_get("toEntityKey")?),
            (row.try_get("callCount")?, row.try_get("errorCount")?),
        ))
    })
    .collect::<Result<_, sqlx::Error>>()?;

    let nodes = sqlx::query(
        r#"SELECT "entityType", "entityKey", "displayName", "identifyingAttributes",
                  "descriptiveAttributes"
           FROM "InventoryItem"
           WHERE "projectId" = $1 AND "entityType" IN ('database', 'remote.service')
           ORDER BY "entityType""#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(nodes.len(), 2, "a database node and a remote one");

    let database_node = &nodes[0];
    assert_eq!(
        database_node.try_get::<String, _>("entityType")?,
        "database"
    );
    assert_eq!(
        database_node.try_get::<Value, _>("identifyingAttributes")?,
        json!({
            "db.system.name": "postgresql",
            "server.address": "orders-db.example.com",
            "db.namespace": "orders",
        })
    );
    assert_eq!(
        database_node.try_get::<String, _>("displayName")?,
        "orders @ orders-db.example.com:5432"
    );
    assert_eq!(
        database_node.try_get::<Value, _>("descriptiveAttributes")?,
        json!({
            "db.system.name": "postgresql",
            "oneuptime.database.endpoint": "orders-db.example.com:5432",
            "server.port": "5432",
        })
    );
    let database_key: String = database_node.try_get("entityKey")?;

    let remote = &nodes[1];
    assert_eq!(remote.try_get::<String, _>("entityType")?, "remote.service");
    assert_eq!(
        remote.try_get::<Value, _>("identifyingAttributes")?,
        json!({"server.address": "api.stripe.com"})
    );
    assert_eq!(
        remote.try_get::<String, _>("displayName")?,
        "api.stripe.com"
    );
    assert_eq!(
        remote.try_get::<Value, _>("descriptiveAttributes")?,
        json!({"network.protocol.name": "http"})
    );
    let remote_key: String = remote.try_get("entityKey")?;

    assert_eq!(
        edges,
        BTreeMap::from([
            ((checkout_key.clone(), payments_key), (1, 0)),
            ((checkout_key.clone(), database_key), (2, 0)),
            ((checkout_key, remote_key), (1, 0)),
        ])
    );
    Ok(())
}
