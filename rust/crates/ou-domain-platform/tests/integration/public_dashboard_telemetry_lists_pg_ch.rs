//! Live PostgreSQL and ClickHouse tests of a public dashboard's trace and log lists (#15351):
//! `POST /api/dashboard/resource-list/:dashboardId/span` and `.../log`, Node's
//! `DashboardAPI.servePublicResourceList` over the telemetry store, with
//! `PublicDashboardResourceListPolicy`'s `buildTracePolicy` and `buildLogPolicy`.
//!
//! For each list: the spans or logs the widget's settings name, in the window the page shows,
//! come back with exactly the fields the widget draws and in its order; one its settings do not
//! name, or one outside the window, is not listed; another project's never is; of the visitor's
//! query only the window is read; and a dashboard the link does not open to the visitor refuses
//! them.
use crate::common;
use crate::common::{send_json, TestResult};
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_telemetry::scrub_hash_token;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use uuid::Uuid;

struct Fixture {
    _pg: ou_testkit::TestPgDatabase,
    _ch: ou_testkit::TestClickHouseDatabase,
    pool: sqlx::PgPool,
    ch: ClickHouseClient,
    router: axum::Router,
    /// The key the server makes an IP Address rule's tokens with.
    secret: String,
    project: Uuid,
    other_project: Uuid,
    now: DateTime<Utc>,
}

fn router_over(store: PgPlatformStore, config: PlatformConfig) -> axum::Router {
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        Arc::new(store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ));
    common::router(state)
}

impl Fixture {
    async fn new() -> TestResult<Option<Self>> {
        let Some((pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let Some((ch_db, ch)) = fresh_clickhouse_tables(&["SpanItemV3", "LogItemV3"]).await? else {
            return Ok(None);
        };
        let config = PlatformConfig::default();
        let secret = config.encryption_secret.clone();
        let store = PgPlatformStore::new(pool.clone(), &config).with_clickhouse(ch.clone());
        let router = router_over(store, config);
        let fixture = Self {
            _pg: pg,
            _ch: ch_db,
            pool,
            ch,
            router,
            secret,
            project: Uuid::new_v4(),
            other_project: Uuid::new_v4(),
            now: Utc::now(),
        };
        for project in [fixture.project, fixture.other_project] {
            fixture
                .insert("Project", &[("_id", id(project)), ("name", json!("Acme"))])
                .await?;
        }
        Ok(Some(fixture))
    }

    /// Inserts a row of `table`, filling every other column the table requires with a value of
    /// its type: each test names what the list reads.
    async fn insert(&self, table: &str, values: &[(&str, Value)]) -> TestResult<Uuid> {
        let columns: Vec<(String, String, bool, bool)> = sqlx::query_as(
            r#"SELECT column_name::text, udt_name::text, is_nullable = 'YES',
                      column_default IS NOT NULL
               FROM information_schema.columns
               WHERE table_schema = 'public' AND table_name = $1"#,
        )
        .bind(table)
        .fetch_all(&self.pool)
        .await?;
        let mut row: BTreeMap<String, Value> = values
            .iter()
            .map(|(column, value)| (column.to_string(), value.clone()))
            .collect();
        let row_id = match row.get("_id").and_then(Value::as_str) {
            Some(text) => Uuid::parse_str(text)?,
            None => {
                let new_id = Uuid::new_v4();
                row.insert("_id".to_string(), id(new_id));
                new_id
            }
        };
        for (name, udt, nullable, has_default) in &columns {
            if row.contains_key(name) || *nullable || *has_default {
                continue;
            }
            let filler = match udt.as_str() {
                "uuid" => id(Uuid::new_v4()),
                "bool" => json!(false),
                "int2" | "int4" | "int8" | "numeric" | "float4" | "float8" => json!(0),
                "timestamptz" | "timestamp" => json!("2026-01-01T00:00:00Z"),
                "jsonb" | "json" => json!({}),
                _ => json!(format!("{name}-{}", Uuid::new_v4().simple())),
            };
            row.insert(name.clone(), filler);
        }
        let mut names = Vec::new();
        let mut placeholders = Vec::new();
        let mut binds: Vec<Option<String>> = Vec::new();
        for (index, (name, value)) in row.iter().enumerate() {
            let udt = columns
                .iter()
                .find(|(column, ..)| column == name)
                .map(|(_, udt, ..)| udt.clone())
                .ok_or_else(|| format!("{table} has no column {name}"))?;
            names.push(format!("\"{name}\""));
            placeholders.push(format!("${}::text::{udt}", index + 1));
            binds.push(match value {
                Value::Null => None,
                Value::String(text) => Some(text.clone()),
                other => Some(other.to_string()),
            });
        }
        let sql = format!(
            "INSERT INTO \"{table}\" ({}) VALUES ({})",
            names.join(", "),
            placeholders.join(", ")
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
        for bind in binds {
            query = query.bind(bind);
        }
        query.execute(&self.pool).await?;
        Ok(row_id)
    }

    /// A public dashboard of the project that draws `components` and `variables`.
    async fn dashboard(
        &self,
        components: &[Value],
        variables: Value,
        extra: &[(&str, Value)],
    ) -> TestResult<Uuid> {
        let mut values = vec![
            ("projectId", id(self.project)),
            ("name", json!("Telemetry Board")),
            (
                "dashboardViewConfig",
                json!({
                    "_type": "DashboardViewConfig",
                    "value": { "components": components, "variables": variables },
                }),
            ),
            ("isPublicDashboard", json!(true)),
            ("isArchived", json!(false)),
        ];
        for (column, value) in extra {
            values.retain(|(c, _)| c != column);
            values.push((column, value.clone()));
        }
        self.insert("Dashboard", &values).await
    }

    async fn public_dashboard(&self, components: &[Value]) -> TestResult<Uuid> {
        self.dashboard(components, json!([]), &[]).await
    }

    async fn list_with(
        &self,
        router: &axum::Router,
        dashboard: Uuid,
        resource_type: &str,
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let response = send_json(
            router,
            Method::POST,
            &format!("/api/dashboard/resource-list/{dashboard}/{resource_type}?limit=50&skip=0"),
            &[],
            &body,
        )
        .await?;
        Ok((response.status, response.json()?))
    }

    async fn list(
        &self,
        dashboard: Uuid,
        resource_type: &str,
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        self.list_with(&self.router, dashboard, resource_type, body)
            .await
    }

    /// The window the page shows: the last hour.
    fn last_hour(&self) -> Value {
        window(self.now - Duration::hours(1), self.now)
    }

    async fn store(&self, table: &str, rows: &[Value]) -> TestResult {
        let mut body = String::new();
        for row in rows {
            body.push_str(&row.to_string());
            body.push('\n');
        }
        self.ch
            .insert_json_each_row_bytes(table, body.as_bytes())
            .await?;
        Ok(())
    }

    /// The widget on a dashboard that is not shared, one that asks its visitors to sign in, and
    /// one that lets in only an address the visitor is not at: each refuses its rows.
    async fn assert_refused_where_the_link_does_not_let_in(
        &self,
        widget: &Value,
        resource_type: &str,
        body: Value,
    ) -> TestResult {
        for (extra, status) in [
            (
                vec![("isPublicDashboard", json!(false))],
                StatusCode::UNAUTHORIZED,
            ),
            (
                vec![("requireSignIn", json!(true))],
                StatusCode::UNAUTHORIZED,
            ),
            (
                vec![("ipWhitelist", json!("203.0.113.9"))],
                StatusCode::FORBIDDEN,
            ),
        ] {
            let dashboard = self
                .dashboard(std::slice::from_ref(widget), json!([]), &extra)
                .await?;
            let (answer, json) = self.list(dashboard, resource_type, body.clone()).await?;
            assert_eq!(answer, status, "{resource_type} {extra:?}: {json}");
            assert!(json.get("data").is_none(), "{resource_type}: {json}");
        }
        Ok(())
    }
}

fn id(value: Uuid) -> Value {
    Value::String(value.to_string())
}

fn at(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn window(start: DateTime<Utc>, end: DateTime<Utc>) -> Value {
    json!({ "_type": "InBetween", "startValue": at(start), "endValue": at(end) })
}

fn widget(component_type: &str, arguments: Value) -> Value {
    json!({
        "componentId": Uuid::new_v4().to_string(),
        "componentType": component_type,
        "arguments": arguments,
    })
}

fn rows(body: &Value) -> Vec<Value> {
    body["data"].as_array().cloned().unwrap_or_default()
}

/// The rows' ids, as the answer writes them (`{ "_type": "ObjectID", "value": ... }`).
fn ids(body: &Value) -> Vec<String> {
    rows(body)
        .iter()
        .filter_map(|row| row["_id"]["value"].as_str().map(str::to_string))
        .collect()
}

fn keys(row: &Value) -> BTreeSet<String> {
    row.as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default()
}

fn key_set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| n.to_string()).collect()
}

/// A span as ingest stores it.
struct Span<'a> {
    project: Uuid,
    name: &'a str,
    status: i64,
    duration_ms: i64,
    start: DateTime<Utc>,
}

fn span_row(span: &Span<'_>) -> (String, Value) {
    let span_id = Uuid::now_v7().to_string();
    let row = json!({
        "projectId": span.project.to_string(),
        "primaryEntityId": span.project.to_string(),
        "primaryEntityType": "OpenTelemetry",
        "startTime": format_clickhouse_datetime64(span.start),
        "endTime": format_clickhouse_datetime64(span.start + Duration::milliseconds(span.duration_ms)),
        "durationUnixNano": span.duration_ms * 1_000_000,
        "traceId": Uuid::new_v4().simple().to_string(),
        "spanId": Uuid::new_v4().simple().to_string()[..16].to_string(),
        "name": span.name,
        "kind": "SPAN_KIND_SERVER",
        "statusCode": span.status,
        "statusMessage": "kept private",
        "attributes": { "http.route": "/checkout" },
        "retentionDate": format_clickhouse_datetime(span.start + Duration::days(15)),
        "_id": span_id,
        "createdAt": format_clickhouse_datetime(span.start),
    });
    (span_id, row)
}

/// A log line as ingest stores it.
struct Log<'a> {
    project: Uuid,
    severity: &'a str,
    body: &'a str,
    attributes: Value,
    time: DateTime<Utc>,
}

fn log_row(log: &Log<'_>) -> (String, Value) {
    let log_id = Uuid::now_v7().to_string();
    let row = json!({
        "projectId": log.project.to_string(),
        "primaryEntityId": log.project.to_string(),
        "primaryEntityType": "OpenTelemetry",
        "time": format_clickhouse_datetime64(log.time),
        "timeUnixNano": 0,
        "severityText": log.severity,
        "severityNumber": 17,
        "attributes": log.attributes,
        "traceId": "trace-kept-private",
        "spanId": "",
        "sessionId": "",
        "body": log.body,
        "retentionDate": format_clickhouse_datetime(log.time + Duration::days(15)),
        "_id": log_id,
        "createdAt": format_clickhouse_datetime(log.time),
    });
    (log_id, row)
}

#[tokio::test]
async fn trace_list_lists_the_spans_of_its_window_and_status() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let now = fx.now;
    let span = |project: Uuid, name: &'static str, status: i64, duration_ms: i64, ago: i64| Span {
        project,
        name,
        status,
        duration_ms,
        start: now - Duration::minutes(ago),
    };
    let seeded = [
        span(fx.project, "checkout", 2, 900, 10),
        span(fx.project, "auth", 2, 100, 20),
        // Ok, not the widget's status.
        span(fx.project, "healthy", 1, 50, 5),
        // Before the window.
        span(fx.project, "yesterday", 2, 700, 180),
        // Another project's.
        span(fx.other_project, "foreign", 2, 800, 8),
    ];
    let mut span_ids = Vec::new();
    let mut table = Vec::new();
    for seed in &seeded {
        let (span_id, row) = span_row(seed);
        span_ids.push(span_id);
        table.push(row);
    }
    fx.store("SpanItemV3", &table).await?;

    let traces = widget("TraceList", json!({ "statusFilter": "2", "maxRows": 10 }));
    let dashboard = fx.public_dashboard(std::slice::from_ref(&traces)).await?;
    // A visitor's query names a project, a status and a name: only its window is read.
    let body = json!({
        "componentId": traces["componentId"],
        "query": {
            "startTime": fx.last_hour(),
            "projectId": fx.other_project.to_string(),
            "statusCode": 1,
        },
        "select": { "statusMessage": true, "attributes": true },
        "sort": { "durationUnixNano": "Ascending" },
    });
    let (status, answer) = fx.list(dashboard, "span", body.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    // Newest first: the widget's own order.
    assert_eq!(ids(&answer), vec![span_ids[0].clone(), span_ids[1].clone()]);
    assert_eq!(answer["count"], 2);
    assert_eq!(answer["skip"], 0);
    assert_eq!(answer["limit"], 50);
    let first = &rows(&answer)[0];
    assert_eq!(
        keys(first),
        key_set(&["_id", "startTime", "name", "statusCode", "durationUnixNano"])
    );
    assert_eq!(first["name"], "checkout");
    assert_eq!(first["statusCode"], 2);
    assert_eq!(first["durationUnixNano"], 900_000_000);
    assert_eq!(first["startTime"]["_type"], "DateTime");
    assert_eq!(first["startTime"]["value"], at(now - Duration::minutes(10)));
    assert_eq!(first["_id"]["_type"], "ObjectID");

    // A header click on one of the widget's columns orders it, and its row cap holds.
    let mut by_duration = body.clone();
    by_duration["widgetSort"] = json!("duration:asc");
    let (_, answer) = fx.list(dashboard, "span", by_duration).await?;
    assert_eq!(ids(&answer), vec![span_ids[1].clone(), span_ids[0].clone()]);
    let capped = widget("TraceList", json!({ "statusFilter": "2", "maxRows": 1 }));
    let capped_board = fx.public_dashboard(std::slice::from_ref(&capped)).await?;
    let (_, answer) = fx
        .list(
            capped_board,
            "span",
            json!({ "componentId": capped["componentId"], "query": { "startTime": fx.last_hour() } }),
        )
        .await?;
    assert_eq!(ids(&answer), vec![span_ids[0].clone()]);

    // Without a status, every span of the window, the project's only.
    let every = widget("TraceList", json!({}));
    let every_board = fx.public_dashboard(std::slice::from_ref(&every)).await?;
    let (_, answer) = fx
        .list(
            every_board,
            "span",
            json!({ "componentId": every["componentId"], "query": { "startTime": fx.last_hour() } }),
        )
        .await?;
    assert_eq!(
        ids(&answer),
        vec![
            span_ids[2].clone(),
            span_ids[0].clone(),
            span_ids[1].clone()
        ]
    );

    fx.assert_refused_where_the_link_does_not_let_in(
        &traces,
        "span",
        json!({ "componentId": traces["componentId"], "query": { "startTime": fx.last_hour() } }),
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn log_stream_lists_the_logs_its_settings_name_newest_first() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let now = fx.now;
    let pod = |name: &str| json!({ "k8s.pod.name": name, "team": "core" });
    let log =
        |project: Uuid, severity: &'static str, body: &'static str, pod_name: &str, ago: i64| Log {
            project,
            severity,
            body,
            attributes: pod(pod_name),
            time: now - Duration::minutes(ago),
        };
    let seeded = [
        log(fx.project, "Error", "timeout", "web-1", 10),
        log(fx.project, "Error", "timeout", "web-1", 5),
        // Another severity, another body, another pod.
        log(fx.project, "Information", "timeout", "web-1", 6),
        log(fx.project, "Error", "timeout reached", "web-1", 7),
        log(fx.project, "Error", "timeout", "web-2", 8),
        // Before the window, and another project's.
        log(fx.project, "Error", "timeout", "web-1", 120),
        log(fx.other_project, "Error", "timeout", "web-1", 9),
    ];
    let mut log_ids = Vec::new();
    let mut table = Vec::new();
    for seed in &seeded {
        let (log_id, row) = log_row(seed);
        log_ids.push(log_id);
        table.push(row);
    }
    fx.store("LogItemV3", &table).await?;

    let stream = widget(
        "LogStream",
        json!({
            "severityFilter": "Error",
            "bodyContains": "  timeout ",
            "attributeFilterQuery": "@k8s.pod.name:web-1",
        }),
    );
    let dashboard = fx.public_dashboard(std::slice::from_ref(&stream)).await?;
    // The visitor's severity, body and order are not read; nor is their project.
    let body = json!({
        "componentId": stream["componentId"],
        "query": {
            "time": fx.last_hour(),
            "severityText": "Information",
            "body": "timeout reached",
            "projectId": fx.other_project.to_string(),
        },
        "widgetSort": "time:asc",
    });
    let (status, answer) = fx.list(dashboard, "log", body).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(ids(&answer), vec![log_ids[1].clone(), log_ids[0].clone()]);
    let first = &rows(&answer)[0];
    assert_eq!(
        keys(first),
        key_set(&["_id", "time", "severityText", "body"])
    );
    assert_eq!(first["severityText"], "Error");
    assert_eq!(first["body"], "timeout");
    assert_eq!(first["time"]["_type"], "DateTime");
    assert_eq!(first["time"]["value"], at(now - Duration::minutes(5)));

    // A stream with no settings lists the project's logs of the window, newest first, up to
    // its row cap.
    let every = widget("LogStream", json!({ "maxRows": 3 }));
    let every_board = fx.public_dashboard(std::slice::from_ref(&every)).await?;
    let (_, answer) = fx
        .list(
            every_board,
            "log",
            json!({ "componentId": every["componentId"], "query": { "time": fx.last_hour() } }),
        )
        .await?;
    assert_eq!(
        ids(&answer),
        vec![log_ids[1].clone(), log_ids[2].clone(), log_ids[3].clone()]
    );

    fx.assert_refused_where_the_link_does_not_let_in(
        &stream,
        "log",
        json!({ "componentId": stream["componentId"], "query": { "time": fx.last_hour() } }),
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_log_stream_follows_the_dashboards_variables() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let now = fx.now;
    let host_attributes = |host: &str| json!({ "resource.host.name": host });
    let seeded = [
        // Two hosts' own logs.
        Log {
            project: fx.project,
            severity: "Error",
            body: "disk full",
            attributes: host_attributes("db-01"),
            time: now - Duration::minutes(3),
        },
        Log {
            project: fx.project,
            severity: "Error",
            body: "disk full",
            attributes: host_attributes("web-01"),
            time: now - Duration::minutes(4),
        },
        // A pod's logs carry a host name too, and are no host's own.
        Log {
            project: fx.project,
            severity: "Error",
            body: "disk full",
            attributes: json!({ "resource.host.name": "node-1", "resource.k8s.pod.name": "api-0" }),
            time: now - Duration::minutes(5),
        },
        // An application's, with no host at all.
        Log {
            project: fx.project,
            severity: "Error",
            body: "disk full",
            attributes: json!({ "resource.service.name": "api" }),
            time: now - Duration::minutes(6),
        },
    ];
    let mut log_ids = Vec::new();
    let mut table = Vec::new();
    for seed in &seeded {
        let (log_id, row) = log_row(seed);
        log_ids.push(log_id);
        table.push(row);
    }
    fx.store("LogItemV3", &table).await?;

    let stream = widget("LogStream", json!({}));
    let variables = json!([
        { "id": "host", "name": "Host", "type": "Telemetry Attribute", "attributeKey": "resource.host.name", "resourceScope": "Host" },
    ]);
    let dashboard = fx
        .dashboard(std::slice::from_ref(&stream), variables, &[])
        .await?;
    let read = |selection: Value| {
        json!({
            "componentId": stream["componentId"],
            "query": { "time": fx.last_hour() },
            "variables": selection,
        })
    };
    // "All" hosts: every host's own logs, never the pod's nor the application's.
    let (status, answer) = fx
        .list(
            dashboard,
            "log",
            read(json!([{ "id": "host", "selectedValue": "" }])),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(ids(&answer), vec![log_ids[0].clone(), log_ids[1].clone()]);
    // A host picked: its logs.
    let (_, answer) = fx
        .list(
            dashboard,
            "log",
            read(json!([{ "id": "host", "selectedValue": "web-01" }])),
        )
        .await?;
    assert_eq!(ids(&answer), vec![log_ids[1].clone()]);
    // The pod's node is no host of the kind, whatever its name.
    let (_, answer) = fx
        .list(
            dashboard,
            "log",
            read(json!([{ "id": "host", "selectedValue": "node-1" }])),
        )
        .await?;
    assert!(ids(&answer).is_empty(), "{answer}");
    // A pick under an id the dashboard has no variable of is not read.
    let (_, answer) = fx
        .list(
            dashboard,
            "log",
            read(json!([{ "id": "other", "selectedValue": "node-1" }])),
        )
        .await?;
    assert_eq!(ids(&answer), vec![log_ids[0].clone(), log_ids[1].clone()]);

    // A service is the one its resource names, by either way to write the attribute (#20429).
    for attribute in ["service.name", "resource.service.name"] {
        let variables = json!([
            { "id": "service", "name": "Service", "type": "Telemetry Attribute", "attributeKey": attribute, "defaultValue": "api" },
        ]);
        let dashboard = fx
            .dashboard(std::slice::from_ref(&stream), variables, &[])
            .await?;
        let (_, answer) = fx.list(dashboard, "log", read(json!([]))).await?;
        assert_eq!(ids(&answer), vec![log_ids[3].clone()], "{attribute}");
    }
    Ok(())
}

#[tokio::test]
async fn an_address_search_also_finds_the_logs_whose_address_was_hashed() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let text = "login, client:203.0.113.7";
    let token = scrub_hash_token(&fx.secret, &fx.project.to_string(), "203.0.113.7");
    let hashed = format!("login, client:{token}");
    let seeded = [
        Log {
            project: fx.project,
            severity: "Warning",
            body: text,
            attributes: json!({}),
            time: fx.now - Duration::minutes(2),
        },
        Log {
            project: fx.project,
            severity: "Warning",
            body: &hashed,
            attributes: json!({}),
            time: fx.now - Duration::minutes(3),
        },
    ];
    let mut log_ids = Vec::new();
    let mut table = Vec::new();
    for seed in &seeded {
        let (log_id, row) = log_row(seed);
        log_ids.push(log_id);
        table.push(row);
    }
    fx.store("LogItemV3", &table).await?;
    let stream = widget("LogStream", json!({ "bodyContains": text }));
    let dashboard = fx.public_dashboard(std::slice::from_ref(&stream)).await?;
    let body = json!({ "componentId": stream["componentId"], "query": { "time": fx.last_hour() } });
    // No rule hashes the project's addresses: the line as written.
    let (_, answer) = fx.list(dashboard, "log", body.clone()).await?;
    assert_eq!(ids(&answer), vec![log_ids[0].clone()]);
    // An IP Address rule that hashes them: the hashed line too.
    fx.insert(
        "LogScrubRule",
        &[
            ("projectId", id(fx.project)),
            ("name", json!("Hash addresses")),
            ("patternType", json!("ipAddress")),
            ("scrubAction", json!("hash")),
            ("version", json!(1)),
        ],
    )
    .await?;
    let (_, answer) = fx.list(dashboard, "log", body).await?;
    assert_eq!(ids(&answer), vec![log_ids[0].clone(), log_ids[1].clone()]);
    Ok(())
}

#[tokio::test]
async fn the_window_is_the_one_part_of_the_query_a_list_reads() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let traces = widget("TraceList", json!({}));
    let stream = widget("LogStream", json!({}));
    let dashboard = fx
        .public_dashboard(&[traces.clone(), stream.clone()])
        .await?;
    let start = at(fx.now - Duration::hours(1));
    let end = at(fx.now);
    for (resource_type, component, key) in
        [("span", &traces, "startTime"), ("log", &stream, "time")]
    {
        let ask = |query: Value| json!({ "componentId": component["componentId"], "query": query });
        let refusals = [
            (
                Value::Null,
                format!("Public dashboard telemetry query requires {key}."),
            ),
            (
                json!({}),
                format!("Public dashboard telemetry query requires {key}."),
            ),
            (
                json!({ key: "2026-12-18T10:00:00.000Z" }),
                format!("Public dashboard telemetry {key} must be an InBetween range."),
            ),
            (
                json!({ key: { "_type": "InBetween", "startValue": "yesterday", "endValue": end } }),
                format!("Public dashboard telemetry {key} range contains an invalid date."),
            ),
            (
                json!({ key: { "_type": "InBetween", "startValue": end, "endValue": start } }),
                format!("Public dashboard telemetry {key} range is invalid."),
            ),
        ];
        for (query, message) in refusals {
            let (status, answer) = fx.list(dashboard, resource_type, ask(query)).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{resource_type}: {answer}");
            assert_eq!(answer["message"], message.as_str());
        }
    }
    // A list of one kind is not the other's.
    let (status, answer) = fx
        .list(
            dashboard,
            "span",
            json!({ "componentId": stream["componentId"], "query": { "startTime": fx.last_hour() } }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        answer["message"],
        "This resource is not part of this dashboard."
    );
    Ok(())
}

#[tokio::test]
async fn a_server_without_its_telemetry_store_says_so() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let traces = widget("TraceList", json!({}));
    let dashboard = fx.public_dashboard(std::slice::from_ref(&traces)).await?;
    let config = PlatformConfig::default();
    let without = router_over(PgPlatformStore::new(fx.pool.clone(), &config), config);
    let (status, answer) = fx
        .list_with(
            &without,
            dashboard,
            "span",
            json!({ "componentId": traces["componentId"], "query": { "startTime": fx.last_hour() } }),
        )
        .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
    assert!(answer.get("data").is_none(), "{answer}");
    Ok(())
}
