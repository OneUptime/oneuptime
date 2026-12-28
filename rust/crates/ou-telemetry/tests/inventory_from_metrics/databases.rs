//! A database's own telemetry - a collector's database receiver, or the OneUptime Database
//! Agent - finds its `DatabaseServer` row by the address it reads when it names no
//! `oneuptime.database.server.id`, and makes one where it may, as Node's
//! `autoDiscoverDatabaseServer` did (`findOrCreateByEndpoint` with the `collector` source):
//! the rows are the database's, stamped and keyed for its pages, and the collector's machine
//! is not what they describe.

use crate::harness::{
    attributes, harness, nanos, on_each_server, says, text, Harness, Reading, TestResult,
};
use chrono::Utc;
use ou_telemetry::correlation::{
    entity_key, key_for_database_endpoint, key_for_database_server_row, EntityType,
};
use ou_telemetry::database_engine_readings::{self, ENGINE_READINGS_CACHE_NAMESPACE};
use ou_telemetry::discovery::{database_report, Batch};
use ou_telemetry::otlp_codec::{AnyValue, KeyValue};
use ou_telemetry::service_resolution::TelemetryPillar;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

const POSTGRES_RECEIVER: &str =
    "github.com/open-telemetry/opentelemetry-collector-contrib/receiver/postgresqlreceiver";
const MYSQL_RECEIVER: &str =
    "github.com/open-telemetry/opentelemetry-collector-contrib/receiver/mysqlreceiver";

/// A generic collector's PostgreSQL receiver: the address it reads, and the machine it runs on.
const RECEIVER: [(&str, &str); 4] = [
    ("server.address", "orders-db.example.com"),
    ("server.port", "5432"),
    ("host.name", "collector-vm-1"),
    ("os.type", "linux"),
];

/// One resource's metrics under the scope `scope`: each reading a gauge of one point.
fn scoped_metrics(scope: &str, resource: &[(&str, &str)], readings: &[Reading<'_>]) -> Value {
    let metrics: Vec<Value> = readings
        .iter()
        .map(|(name, value, labels)| {
            json!({ "name": name, "gauge": { "dataPoints": [{
                "timeUnixNano": nanos(Utc::now()),
                "asDouble": value,
                "attributes": attributes(labels),
            }] } })
        })
        .collect();
    json!({
        "resource": { "attributes": attributes(resource) },
        "scopeMetrics": [{ "scope": { "name": scope }, "metrics": metrics }],
    })
}

/// The endpoint the ingest reads off `resource` under `receiver`, as its rows' key holds it.
fn endpoint_key(
    project_id: &str,
    resource: &[(&str, &str)],
    receiver: Option<&'static str>,
) -> Result<String, String> {
    let attributes: Vec<KeyValue> = resource
        .iter()
        .map(|(key, value)| KeyValue {
            key: (*key).to_string(),
            value: AnyValue::String((*value).to_string()),
        })
        .collect();
    let batch = Batch {
        receiver_system: receiver,
        ..Batch::of(TelemetryPillar::Metrics)
    };
    let report = database_report(&attributes, batch).ok_or("a database's telemetry")?;
    let endpoint = report.endpoint().ok_or("an endpoint")?;
    Ok(key_for_database_endpoint(
        project_id,
        &endpoint.host,
        endpoint.port,
        endpoint.kubernetes_cluster_name.as_deref(),
    ))
}

fn host_key(project_id: &str, host: &str) -> String {
    let id: BTreeMap<String, String> = [("host.name".to_string(), host.to_string())].into();
    entity_key(project_id, EntityType::Host, &id)
}

/// The stored rows of `table` named `name` (a metric's), or every one when `name` is empty.
async fn stored_named(
    h: &Harness,
    table: &str,
    name: &str,
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    Ok(h.stored(table)
        .await?
        .into_iter()
        .filter(|row| name.is_empty() || text(row, "name") == name)
        .collect())
}

fn keys(row: &Value) -> Vec<String> {
    row.get("entityKeys")
        .and_then(Value::as_array)
        .map(|keys| {
            keys.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The text of `row`'s attribute `key`.
fn attribute<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get("attributes")
        .and_then(|attributes| attributes.get(key))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// What the database's feed says, by kind of line.
async fn feed(h: &Harness, kind: &str) -> Result<Vec<Value>, sqlx::Error> {
    h.rows(&format!(
        r#"SELECT "feedInfoInMarkdown", "moreInformationInMarkdown" FROM "DatabaseServerFeed"
           WHERE "projectId" = $1 AND "databaseServerFeedEventType" = '{kind}'
           ORDER BY "createdAt""#
    ))
    .await
}

/// A column of a database's row a test sets.
#[derive(Clone, Copy)]
enum Column<'a> {
    Text(&'a str),
    Number(i32),
    Flag(bool),
    Now,
}

/// A database a person added (or another discovery made), with its endpoint.
async fn database(
    h: &Harness,
    columns: &[(&str, Column<'_>)],
    endpoint: Option<&str>,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    let mut insert = sqlx::QueryBuilder::<sqlx::Postgres>::new(
        r#"INSERT INTO "DatabaseServer" (_id, "projectId", slug, "databaseIdentifier", version"#,
    );
    let mut names: Vec<(&str, Column<'_>)> = columns.to_vec();
    for (default, value) in [
        ("name", Column::Text("orders")),
        ("dbSystem", Column::Text("postgresql")),
        ("discoverySource", Column::Text("manual")),
    ] {
        if !names.iter().any(|(name, _)| *name == default) {
            names.push((default, value));
        }
    }
    for (name, _) in &names {
        insert.push(format!(r#", "{name}""#));
    }
    insert
        .push(") VALUES (")
        .push_bind(id)
        .push(", ")
        .push_bind(Uuid::parse_str(&h.project_id)?)
        .push(", 'orders', ")
        .push_bind(id.to_string())
        .push(", 1");
    for (_, value) in &names {
        insert.push(", ");
        match *value {
            Column::Text(text) => insert.push_bind(text.to_string()),
            Column::Number(number) => insert.push_bind(number),
            Column::Flag(flag) => insert.push_bind(flag),
            Column::Now => insert.push("now()"),
        };
    }
    insert.push(")");
    insert.build().execute(&h.pool).await?;
    if let Some(endpoint) = endpoint {
        sqlx::query(
            r#"INSERT INTO "DatabaseServerEndpoint" ("projectId", "databaseServerId", endpoint,
                   "isPrimary", source, version)
               VALUES ($1::uuid, $2, $3, true, 'auto', 1)"#,
        )
        .bind(&h.project_id)
        .bind(id)
        .bind(endpoint)
        .execute(&h.pool)
        .await?;
    }
    Ok(id)
}

#[tokio::test]
async fn a_receiver_s_database_is_found_by_the_address_it_reads_and_owns_its_telemetry(
) -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.metrics(vec![scoped_metrics(
        POSTGRES_RECEIVER,
        &RECEIVER,
        &[("postgresql.backends", 3.0, &[])],
    )])
    .await?;

    let row = h
        .row(
            r#"SELECT _id::text AS id, name, "dbSystem", "databaseIdentifier", "serverAddress",
                  "serverPort", "discoverySource", "otelCollectorStatus",
                  "collectorLastSeenAt" IS NOT NULL AS "collectorSeen",
                  "lastSeenAt" IS NOT NULL AS "seen", "agentVersion", "dbVersion"
               FROM "DatabaseServer" WHERE "projectId" = $1"#,
        )
        .await?;
    says(
        &row,
        &json!({
            "name": "PostgreSQL orders-db.example.com:5432",
            "dbSystem": "postgresql",
            "databaseIdentifier": "postgresql|orders-db.example.com:5432",
            "serverAddress": "orders-db.example.com",
            "serverPort": 5432,
            "discoverySource": "collector",
            "otelCollectorStatus": "connected",
            "collectorSeen": true,
            "seen": true,
            "agentVersion": null,
            "dbVersion": null,
        }),
    );
    let id = text(&row, "id").to_string();
    says(
        &h.row(
            r#"SELECT endpoint, "isPrimary", source, "databaseServerId"::text AS owner
               FROM "DatabaseServerEndpoint" WHERE "projectId" = $1"#,
        )
        .await?,
        &json!({
            "endpoint": "orders-db.example.com:5432", "isPrimary": true, "source": "auto",
            "owner": id,
        }),
    );
    // The machine its collector runs on is not what the batch describes.
    assert_eq!(h.count("Host").await?, 0);
    let created = feed(&h, "DatabaseServerCreated").await?;
    assert_eq!(created.len(), 1, "{created:?}");
    let info = text(&created[0], "feedInfoInMarkdown");
    assert!(
        info.contains("was created automatically: reported by an OpenTelemetry Collector database receiver, which sent engine metrics for orders-db.example.com:5432."),
        "{info}"
    );
    assert!(info.contains(&format!("/databases/{id}")), "{info}");
    let more = text(&created[0], "moreInformationInMarkdown");
    assert!(
        more.contains("**Discovered from**: OpenTelemetry Collector"),
        "{more}"
    );
    assert!(
        more.contains("**Database identifier**: `postgresql|orders-db.example.com:5432`"),
        "{more}"
    );

    let rows = stored_named(&h, "MetricItemV3", "postgresql.backends").await?;
    let metric = rows.first().ok_or("the reading")?;
    says(
        metric,
        &json!({"primaryEntityType": "DatabaseServer", "primaryEntityId": id, "hostEntityKey": ""}),
    );
    assert_eq!(attribute(metric, "oneuptime.database.server.id"), id);
    assert_eq!(
        attribute(metric, "oneuptime.database.server.name"),
        "PostgreSQL orders-db.example.com:5432"
    );
    let project = &h.project_id;
    let keys = keys(metric);
    assert!(keys.contains(&endpoint_key(project, &RECEIVER, Some("postgresql"))?));
    assert!(keys.contains(&key_for_database_server_row(project, &id)));
    assert!(!keys.contains(&host_key(project, "collector-vm-1")));
    // Nor is its machine charted as alive from it.
    assert!(stored_named(&h, "MetricItemV3", "oneuptime.host.heartbeat")
        .await?
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn the_database_agent_s_database_starts_with_its_versions() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let agent = [
        ("db.system.name", "postgresql"),
        ("server.address", "orders-db.example.com"),
        ("server.port", "5432"),
        ("oneuptime.database.agent", "true"),
        ("oneuptime.agent.version", "0.161.0"),
        ("db.system.version", "16.2"),
    ];
    h.metrics(vec![scoped_metrics(
        "oneuptime-database-agent",
        &agent,
        &[("postgresql.backends", 3.0, &[])],
    )])
    .await?;
    says(
        &h.row(
            r#"SELECT "agentVersion", "dbVersion", "discoverySource" FROM "DatabaseServer"
               WHERE "projectId" = $1"#,
        )
        .await?,
        &json!({"agentVersion": "0.161.0", "dbVersion": "16.2", "discoverySource": "collector"}),
    );
    let created = feed(&h, "DatabaseServerCreated").await?;
    let info = text(
        created.first().ok_or("the created line")?,
        "feedInfoInMarkdown",
    );
    assert!(
        info.contains("reported by the Database Agent 0.161.0, which sent engine metrics for orders-db.example.com:5432."),
        "{info}"
    );
    let more = text(&created[0], "moreInformationInMarkdown");
    assert!(
        more.contains("The OneUptime Database Agent sent engine metrics for a database this project did not have yet"),
        "{more}"
    );
    Ok(())
}

#[tokio::test]
async fn a_linked_database_takes_its_telemetry_and_the_address_it_reports() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let linked = database(&h, &[], None).await?;
    let upper = linked.to_string().to_uppercase();
    let resource = [
        ("oneuptime.database.server.id", upper.as_str()),
        ("db.system.name", "postgresql"),
        ("server.address", "orders-db.example.com"),
        ("server.port", "5432"),
    ];
    h.metrics(vec![scoped_metrics(
        POSTGRES_RECEIVER,
        &resource,
        &[("postgresql.backends", 3.0, &[])],
    )])
    .await?;
    // The row it names, and no other.
    assert_eq!(h.count("DatabaseServer").await?, 1);
    let id = linked.to_string();
    says(
        &h.row(
            r#"SELECT endpoint, "isPrimary", source, "databaseServerId"::text AS owner
               FROM "DatabaseServerEndpoint" WHERE "projectId" = $1"#,
        )
        .await?,
        &json!({
            "endpoint": "orders-db.example.com:5432", "isPrimary": false, "source": "auto",
            "owner": id,
        }),
    );
    let rows = stored_named(&h, "MetricItemV3", "postgresql.backends").await?;
    let metric = rows.first().ok_or("the reading")?;
    says(
        metric,
        &json!({"primaryEntityType": "DatabaseServer", "primaryEntityId": id}),
    );
    assert_eq!(attribute(metric, "oneuptime.database.server.id"), id);
    let project = &h.project_id;
    let keys = keys(metric);
    assert!(keys.contains(&key_for_database_server_row(project, &id)));
    // Its row's key places the rows: the address it reported keys nothing.
    assert!(!keys.contains(&endpoint_key(project, &resource, Some("postgresql"))?));
    Ok(())
}

#[tokio::test]
async fn a_link_to_no_row_of_the_project_falls_back_to_the_address() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let elsewhere = Uuid::new_v4().to_string();
    let resource = [
        ("oneuptime.database.server.id", elsewhere.as_str()),
        ("db.system.name", "postgresql"),
        ("server.address", "orders-db.example.com"),
        ("server.port", "5432"),
    ];
    h.metrics(vec![scoped_metrics(
        POSTGRES_RECEIVER,
        &resource,
        &[("postgresql.backends", 3.0, &[])],
    )])
    .await?;
    let row = h
        .row(r#"SELECT _id::text AS id FROM "DatabaseServer" WHERE "projectId" = $1"#)
        .await?;
    let id = text(&row, "id").to_string();
    assert_ne!(id, elsewhere);
    let rows = stored_named(&h, "MetricItemV3", "postgresql.backends").await?;
    let metric = rows.first().ok_or("the reading")?;
    let project = &h.project_id;
    let keys = keys(metric);
    // Found by its endpoint: the endpoint's key, and its owner's.
    assert!(keys.contains(&endpoint_key(project, &resource, Some("postgresql"))?));
    assert!(keys.contains(&key_for_database_server_row(project, &id)));
    assert!(!keys.contains(&key_for_database_server_row(project, &elsewhere)));
    Ok(())
}

#[tokio::test]
async fn an_address_only_its_network_resolves_makes_no_database_and_its_rows_wait_for_one(
) -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let resource = [
        ("server.address", "postgres"),
        ("host.name", "collector-vm-1"),
        ("os.type", "linux"),
    ];
    h.metrics(vec![scoped_metrics(
        POSTGRES_RECEIVER,
        &resource,
        &[("postgresql.backends", 3.0, &[])],
    )])
    .await?;
    assert_eq!(h.count("DatabaseServer").await?, 0);
    // No database owns the batch, so it routes as any other: to the collector's machine.
    assert_eq!(h.count("Host").await?, 1);
    let rows = stored_named(&h, "MetricItemV3", "postgresql.backends").await?;
    let metric = rows.first().ok_or("the reading")?;
    assert_eq!(text(metric, "primaryEntityType"), "Host");
    assert_eq!(attribute(metric, "oneuptime.database.server.id"), "");
    // A row that owns the address later finds what came before it.
    assert!(keys(metric).contains(&endpoint_key(&h.project_id, &resource, Some("postgresql"))?));
    assert!(
        !stored_named(&h, "MetricItemV3", "oneuptime.host.heartbeat")
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn a_host_agent_that_reads_a_database_too_stays_the_host_s() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let resource = [
        ("db.system.name", "postgresql"),
        ("server.address", "orders-db.example.com"),
        ("server.port", "5432"),
        ("host.name", "db-vm-1"),
        ("os.type", "linux"),
    ];
    h.metrics(vec![scoped_metrics(
        "hostmetrics",
        &resource,
        &[
            ("system.cpu.utilization", 0.5, &[("state", "user")]),
            ("postgresql.backends", 3.0, &[]),
        ],
    )])
    .await?;
    let row = h
        .row(r#"SELECT _id::text AS id FROM "DatabaseServer" WHERE "projectId" = $1"#)
        .await?;
    let id = text(&row, "id").to_string();
    assert_eq!(h.count("Host").await?, 1);
    let rows = stored_named(&h, "MetricItemV3", "postgresql.backends").await?;
    let metric = rows.first().ok_or("the reading")?;
    assert_eq!(text(metric, "primaryEntityType"), "Host");
    // The database is stamped and keyed all the same.
    assert_eq!(attribute(metric, "oneuptime.database.server.id"), id);
    let project = &h.project_id;
    let keys = keys(metric);
    assert!(keys.contains(&key_for_database_server_row(project, &id)));
    assert!(keys.contains(&host_key(project, "db-vm-1")));
    assert!(
        !stored_named(&h, "MetricItemV3", "oneuptime.host.heartbeat")
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn a_receiver_s_log_lines_are_its_database_s() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.logs(vec![json!({
        "resource": { "attributes": attributes(&RECEIVER) },
        "scopeLogs": [{
            "scope": { "name": POSTGRES_RECEIVER },
            "logRecords": [{
                "timeUnixNano": nanos(Utc::now()),
                "body": { "stringValue": "duration: 1520 ms  statement: SELECT 1" },
            }],
        }],
    })])
    .await?;
    let row = h
        .row(r#"SELECT _id::text AS id FROM "DatabaseServer" WHERE "projectId" = $1"#)
        .await?;
    let id = text(&row, "id").to_string();
    assert_eq!(h.count("Host").await?, 0);
    let logs = stored_named(&h, "LogItemV3", "").await?;
    let log = logs.first().ok_or("the log line")?;
    says(
        log,
        &json!({"primaryEntityType": "DatabaseServer", "primaryEntityId": id}),
    );
    assert_eq!(attribute(log, "oneuptime.database.server.id"), id);
    assert_eq!(
        attribute(log, "oneuptime.database.server.name"),
        "PostgreSQL orders-db.example.com:5432"
    );
    Ok(())
}

#[tokio::test]
async fn a_collector_corrects_the_engine_application_traces_named() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let shop = database(
        &h,
        &[
            ("name", Column::Text("MySQL shop-db.example.com:3306")),
            ("dbSystem", Column::Text("mysql")),
            ("discoverySource", Column::Text("client-spans")),
            ("serverAddress", Column::Text("shop-db.example.com")),
            ("serverPort", Column::Number(3306)),
        ],
        Some("shop-db.example.com:3306"),
    )
    .await?;
    h.metrics(vec![scoped_metrics(
        MYSQL_RECEIVER,
        &[
            ("mysql.instance.endpoint", "shop-db.example.com:3306"),
            (
                "db.system.version",
                "10.11.7-MariaDB-1:10.11.7+maria~ubu2204",
            ),
        ],
        &[("mysql.threads", 4.0, &[])],
    )])
    .await?;
    // The row applications found, not a second one.
    assert_eq!(h.count("DatabaseServer").await?, 1);
    let row = h
        .row(
            r#"SELECT _id::text AS id, name, "dbSystem", "dbSystemSource" FROM "DatabaseServer"
               WHERE "projectId" = $1"#,
        )
        .await?;
    says(
        &row,
        &json!({
            "id": shop.to_string(),
            "name": "MariaDB shop-db.example.com:3306",
            "dbSystem": "mariadb",
            "dbSystemSource": "collector",
        }),
    );
    let updated = feed(&h, "DatabaseServerUpdated").await?;
    let info = text(
        updated.first().ok_or("the identified line")?,
        "feedInfoInMarkdown",
    );
    assert!(
        info.contains("is now identified as **MariaDB** (it was shown as MySQL), from its OpenTelemetry Collector receiver or Database Agent."),
        "{info}"
    );
    let matched = h
        .row(
            r#"SELECT "lastMatchedAt" IS NOT NULL AS matched FROM "DatabaseServerEndpoint"
               WHERE "projectId" = $1"#,
        )
        .await?;
    says(&matched, &json!({"matched": true}));
    Ok(())
}

#[tokio::test]
async fn a_database_discovery_archived_is_restored_when_its_collector_reports() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let archived = database(
        &h,
        &[
            ("discoverySource", Column::Text("collector")),
            ("isArchived", Column::Flag(true)),
            ("autoArchivedAt", Column::Now),
            ("archivedAt", Column::Now),
        ],
        Some("orders-db.example.com:5432"),
    )
    .await?;
    h.metrics(vec![scoped_metrics(
        POSTGRES_RECEIVER,
        &RECEIVER,
        &[("postgresql.backends", 3.0, &[])],
    )])
    .await?;
    says(
        &h.row(
            r#"SELECT _id::text AS id, "isArchived", "autoArchivedAt" FROM "DatabaseServer"
               WHERE "projectId" = $1"#,
        )
        .await?,
        &json!({"id": archived.to_string(), "isArchived": false, "autoArchivedAt": null}),
    );
    assert_eq!(feed(&h, "DatabaseServerRestored").await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_database_s_engine_readings_are_kept_with_the_health_its_templates_give() -> TestResult {
    on_each_server(engine_readings_and_their_health).await
}

async fn engine_readings_and_their_health(h: Harness) -> TestResult {
    let batch = |backends: f64| {
        scoped_metrics(
            POSTGRES_RECEIVER,
            &RECEIVER,
            &[
                ("postgresql.backends", backends, &[]),
                ("postgresql.connection.max", 100.0, &[]),
                // Not a metric any template reads.
                ("postgresql.table.vacuum.count", 3.0, &[]),
            ],
        )
    };
    let health = || async {
        h.row(
            r#"SELECT _id::text AS id, "engineReadings" AS readings, "engineHealth" AS health,
                  "engineReadingsAt" IS NOT NULL AS "readAt"
               FROM "DatabaseServer" WHERE "projectId" = $1"#,
        )
        .await
    };

    // 85 of 100 connections: the Warning line (80%) is crossed, the Critical one (95%) is not.
    h.metrics(vec![batch(85.0)]).await?;
    let row = health().await?;
    says(&row, &json!({ "health": "degraded", "readAt": true }));
    let instance = &row["readings"]["instances"]["orders-db.example.com:5432"];
    // The Engine Metrics Stopped template's heartbeat count is read too.
    assert_eq!(
        instance["values"],
        json!({
            "Sum|postgresql.backends|": 85,
            "Sum|postgresql.connection.max|": 100,
            "Count|postgresql.connection.max|": 1,
        })
    );
    assert!(
        instance["at"].as_str().is_some_and(|at| at.ends_with('Z')),
        "{instance}"
    );

    // Within the minute, another batch's readings wait for the next window.
    h.metrics(vec![batch(99.0)]).await?;
    says(&health().await?, &json!({ "health": "degraded" }));

    // The next window: 99 of 100 crosses the Critical line.
    let id = text(&row, "id").to_string();
    database_engine_readings::clear_memo();
    h.forget_keys(&[format!(
        "{ENGINE_READINGS_CACHE_NAMESPACE}-{id}:orders-db.example.com:5432"
    )])
    .await;
    h.metrics(vec![batch(99.0)]).await?;
    let row = health().await?;
    says(&row, &json!({ "health": "unhealthy" }));
    assert_eq!(
        row["readings"]["instances"]["orders-db.example.com:5432"]["values"]
            ["Sum|postgresql.backends|"],
        json!(99)
    );
    Ok(())
}
