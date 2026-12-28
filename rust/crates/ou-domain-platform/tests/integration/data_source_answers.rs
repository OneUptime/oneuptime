//! What a chart and a table read from every kind of data source, and what the tiles of a public
//! dashboard read of the project's own metrics, through the server's own routes. The reference is
//! `fixtures/answers_of_data_sources.json`: for one set of data per kind of source it has the
//! query, what the source is asked, what it gives, and the answer that the Dashboard draws. The
//! Dashboard's side of the same file is `DataSourceAnswersOfTheServer.test.tsx`.
use crate::common::{self, send_json, user_headers, TestResult};
use crate::wave3_mysql_mssql_connectors::{
    start_fake_mssql, start_fake_mysql, utf16le, FakeAnswer, RunningFake, TdsFakeAnswer, TdsFakeCol,
};
use axum::extract::{Request, State};
use axum::http::{header, HeaderName, Method, StatusCode};
use axum::routing::any;
use axum::Router;
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Timelike as _, Utc};
use ou_config::js_json::{self, JsValue};
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_domain_platform::live_data_source::LiveDataSourceExecutor;
use ou_domain_platform::state::{
    InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig, PlatformDomainState, PlatformStore,
};
use ou_domain_platform::testing::TwinStore;
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::task::JoinHandle;
use uuid::Uuid;

const QUERY: &str = "/api/data-source/query";
/// The two kinds of answer, by their name in the file and in a request.
const KINDS: [(&str, &str); 2] = [("timeSeries", "TimeSeries"), ("table", "Table")];

fn reference() -> TestResult<JsValue> {
    let text = include_str!("fixtures/answers_of_data_sources.json");
    js_json::parse(text).ok_or_else(|| "the reference is JSON".into())
}

/// The part of the reference for one kind of data source.
fn source_of<'a>(reference: &'a JsValue, kind: &str) -> TestResult<&'a JsValue> {
    let mut sources = reference["sources"].as_array().into_iter().flatten();
    let source = sources.find(|source| source["type"] == kind);
    source.ok_or_else(|| format!("the reference has no {kind}").into())
}

fn text_of(value: &JsValue) -> TestResult<&str> {
    value.as_str().ok_or_else(|| "a text".into())
}

/// A project with an owner, over a PostgreSQL database of the test's own.
struct Project {
    router: Router,
    store: Arc<TwinStore>,
    id: String,
    owner: String,
}

impl Project {
    fn over(pool: &PgPool, clickhouse: Option<(&ClickHouseConfig, ClickHouseClient)>) -> Self {
        // The sources stand on this machine.
        let reachable = |name: &str, usual: &str| {
            let url = std::env::var(name)
                .ok()
                .and_then(|url| url::Url::parse(&url).ok());
            let host = url.and_then(|url| url.host_str().map(str::to_string));
            AllowlistEntry::parse(host.as_deref().unwrap_or(usual))
        };
        let hosts = ["OU_TEST_PG_URL", "OU_TEST_CLICKHOUSE_URL", "none"];
        let policy = SsrfPolicy {
            allow_private_networks: true,
            allowlist: hosts
                .into_iter()
                .filter_map(|name| reachable(name, "127.0.0.1"))
                .collect(),
            ..SsrfPolicy::default()
        };
        let mut config = PlatformConfig::default();
        let mut client = None;
        if let Some((settings, connected)) = clickhouse {
            config = config.with_clickhouse(settings.clone());
            client = Some(connected);
        }
        let store = TwinStore::over(pool.clone(), &config);
        let state = PlatformDomainState::with_components(
            config,
            Arc::clone(&store) as Arc<dyn PlatformStore>,
            Arc::new(LiveDataSourceExecutor::new(client, policy)),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        );
        Self {
            router: common::router(Arc::new(state)),
            store,
            id: Uuid::new_v4().to_string(),
            owner: Uuid::new_v4().to_string(),
        }
    }

    /// A data source of the project with these columns.
    async fn data_source(&self, kind: &str, columns: Value) -> TestResult<String> {
        let id = Uuid::new_v4().to_string();
        let mut row = json!({
            "_id": id, "projectId": self.id, "name": kind, "dataSourceType": kind,
        });
        for (name, value) in columns.as_object().into_iter().flatten() {
            row[name] = value.clone();
        }
        self.store.seed_row("DataSource", row).await?;
        Ok(id)
    }

    /// What the Dashboard is answered to the query of `asked`: the text of its `result`.
    async fn result(
        &self,
        reference: &JsValue,
        source_id: &str,
        asked: &JsValue,
        result_kind: &str,
    ) -> TestResult<String> {
        let mut body = json!({
            "dataSourceId": source_id,
            "query": text_of(&asked["query"])?,
            "resultKind": result_kind,
            "startDate": text_of(&reference["window"]["startDate"])?,
            "endDate": text_of(&reference["window"]["endDate"])?,
            "stepInSeconds": Value::from(reference["window"]["stepInSeconds"].clone()),
        });
        if let Some(labels) = asked.get("seriesLabels") {
            body["seriesLabels"] = Value::from(labels.clone());
        }
        let headers = user_headers(&self.owner, &self.id);
        let answer = send_json(&self.router, Method::POST, QUERY, &headers, &body).await?;
        result_of(answer.status, &answer.body, result_kind)
    }
}

/// The text of the `result` in an answer, with its fields in the order they were sent.
fn result_of(status: StatusCode, body: &[u8], result_kind: &str) -> TestResult<String> {
    let text = String::from_utf8_lossy(body);
    assert_eq!(status, StatusCode::OK, "{text}");
    let answer = js_json::parse(&text).ok_or("an answer in JSON")?;
    assert_eq!(answer["resultKind"], result_kind);
    Ok(js_json::stringify(&answer["result"]))
}

/// A server that answers every request with the text it was given last, and keeps the requests.
struct Behind {
    url: String,
    gives: Arc<Mutex<String>>,
    asked: Arc<Mutex<Vec<Value>>>,
    task: JoinHandle<()>,
}

impl Drop for Behind {
    fn drop(&mut self) {
        self.task.abort();
    }
}

type Kept = (Arc<Mutex<String>>, Arc<Mutex<Vec<Value>>>);

async fn answer_and_keep(
    State((gives, asked)): State<Kept>,
    request: Request,
) -> ([(HeaderName, &'static str); 1], String) {
    let (parts, body) = request.into_parts();
    let body = axum::body::to_bytes(body, 1 << 20).await;
    let query = parts.uri.query().unwrap_or_default();
    let fields = url::form_urlencoded::parse(query.as_bytes());
    let fields: serde_json::Map<String, Value> = fields
        .map(|(name, value)| (name.into_owned(), json!(value)))
        .collect();
    let mut one = json!({
        "method": parts.method.as_str(), "path": parts.uri.path(), "fields": fields,
    });
    if let Ok(body) = serde_json::from_slice::<Value>(&body.unwrap_or_default()) {
        one["body"] = body;
    }
    asked.lock().push(one);
    let json = [(header::CONTENT_TYPE, "application/json")];
    (json, gives.lock().clone())
}

impl Behind {
    async fn http() -> TestResult<Self> {
        let gives = Arc::new(Mutex::new(String::new()));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let state = (Arc::clone(&gives), Arc::clone(&asked));
        let app = Router::new()
            .fallback(any(answer_and_keep))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            url,
            gives,
            asked,
            task,
        })
    }
}

#[tokio::test]
async fn prometheus_loki_elasticsearch_and_a_rest_api_are_drawn_as_they_answer() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::over(&pool, None);
    let reference = reference()?;
    for kind in ["Prometheus", "Loki", "Elasticsearch", "REST API"] {
        let source = source_of(&reference, kind)?;
        let behind = Behind::http().await?;
        let columns = json!({
            "url": behind.url,
            "additionalOptions": Value::from(source["additionalOptions"].clone()),
        });
        let id = project.data_source(kind, columns).await?;
        for (name, result_kind) in KINDS {
            let asked = &source[name];
            *behind.gives.lock() = js_json::stringify(&asked["given"]);
            let result = project.result(&reference, &id, asked, result_kind).await?;
            assert_eq!(
                result,
                js_json::stringify(&asked["answer"]),
                "{kind} {name}"
            );
            let requests = std::mem::take(&mut *behind.asked.lock());
            let mut expected = Value::from(asked["asked"].clone());
            if (kind, name) == ("Loki", "timeSeries") {
                // Node asked for 11,001 log lines too, more than Loki gives, so whoever charts log
                // lines read that and not that they cannot be charted. Numbers have no such limit.
                let limit = expected["fields"].as_object_mut();
                assert!(limit.and_then(|fields| fields.remove("limit")).is_some());
            }
            assert_eq!(requests, [expected], "{kind} {name}");
        }
    }
    Ok(())
}

/// The columns of a data source for a database at `url`.
fn database_at(url: &str) -> TestResult<Value> {
    let url = url::Url::parse(url)?;
    let password = url.password().map(str::to_string);
    let name = url.path().trim_start_matches('/');
    Ok(json!({
        "databaseHost": url.host_str(),
        "databasePort": url.port(),
        "databaseName": (!name.is_empty()).then_some(name),
        "username": (!url.username().is_empty()).then_some(url.username()),
        "password": password,
    }))
}

#[tokio::test]
async fn postgresql_and_clickhouse_are_drawn_as_they_answer() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (clickhouse, _) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&[]).await?);
    let project = Project::over(&pool, None);
    let reference = reference()?;
    let mut of_clickhouse = database_at(&clickhouse.server().base_url)?;
    of_clickhouse["username"] = json!(clickhouse.server().username);
    of_clickhouse["password"] = json!(clickhouse.server().password);
    for (kind, columns) in [
        (
            "PostgreSQL",
            database_at(&std::env::var("OU_TEST_PG_URL")?)?,
        ),
        ("ClickHouse", of_clickhouse),
    ] {
        let source = source_of(&reference, kind)?;
        let id = project.data_source(kind, columns).await?;
        for (name, result_kind) in KINDS {
            let asked = &source[name];
            let result = project.result(&reference, &id, asked, result_kind).await?;
            assert_eq!(
                result,
                js_json::stringify(&asked["answer"]),
                "{kind} {name}"
            );
        }
    }
    Ok(())
}

/// The columns and the rows that the reference gives a database's table: the name and the type
/// of each column, and each cell's text.
type Given = (Vec<(String, String)>, Vec<Vec<Option<String>>>);

fn given_rows(asked: &JsValue) -> TestResult<Given> {
    let columns = asked["given"]["columns"].as_array().into_iter().flatten();
    let columns: TestResult<Vec<_>> = columns
        .map(|column| {
            let name = text_of(&column["name"])?.to_string();
            Ok((name, text_of(&column["type"])?.to_string()))
        })
        .collect();
    let rows = asked["given"]["rows"].as_array().into_iter().flatten();
    let rows = rows.map(|row| {
        let cells = row.as_array().into_iter().flatten();
        cells
            .map(|cell| cell.as_str().map(str::to_string))
            .collect()
    });
    Ok((columns?, rows.collect()))
}

/// Which of the two queries of the reference a statement is.
fn asked_by<'a>(source: &'a JsValue, sql: &str) -> Option<&'a JsValue> {
    let mut kinds = KINDS.iter().map(|(name, _)| &source[*name]);
    kinds.find(|asked| {
        let query = asked["query"].as_str().unwrap_or_default();
        sql.starts_with(query.split(" WHERE").next().unwrap_or(query))
    })
}

/// The type of a MySQL column, as it is sent.
fn mysql_type(name: &str) -> TestResult<u8> {
    Ok(match name {
        "double" => 0x05,
        "int" => 0x03,
        "bigint" => 0x08,
        "date" => 0x0a,
        "datetime" => 0x0c,
        "json" => 0xf5,
        "decimal" => 0xf6,
        "varchar" => 0xfd,
        other => return Err(format!("no MySQL type {other}").into()),
    })
}

fn mysql_answer(asked: &JsValue) -> TestResult<FakeAnswer> {
    let (columns, rows) = given_rows(asked)?;
    let columns: TestResult<Vec<(String, u8)>> = columns
        .into_iter()
        .map(|(name, kind)| Ok((name, mysql_type(&kind)?)))
        .collect();
    let rows = rows.into_iter().map(|row| {
        let cells = row.into_iter().map(|cell| cell.map(String::into_bytes));
        cells.collect()
    });
    Ok(FakeAnswer::Rows(columns?, rows.collect()))
}

/// The type of a SQL Server column and one of its cells, as they are sent.
fn sql_server_type(name: &str) -> TestResult<Vec<u8>> {
    Ok(match name {
        "nvarchar(100)" => vec![0xe7, 0xc8, 0x00, 0x09, 0x04, 0xd0, 0x00, 0x34],
        "int" => vec![0x26, 4],
        "bigint" => vec![0x26, 8],
        "float" => vec![0x6d, 8],
        "bit" => vec![0x68, 1],
        "date" => vec![0x28],
        "datetime2(0)" => vec![0x2a, 0],
        "uniqueidentifier" => vec![0x24, 16],
        other => return Err(format!("no SQL Server type {other}").into()),
    })
}

fn sql_server_cell(kind: &str, text: Option<&str>) -> TestResult<Vec<u8>> {
    let days = |day: NaiveDate| -> TestResult<[u8; 3]> {
        let first = NaiveDate::from_ymd_opt(1, 1, 1).ok_or("the first day")?;
        let [a, b, c, _] = u32::try_from((day - first).num_days())?.to_le_bytes();
        Ok([a, b, c])
    };
    let Some(text) = text else {
        let none: &[u8] = if kind == "nvarchar(100)" {
            &[0xff, 0xff]
        } else {
            &[0]
        };
        return Ok(none.to_vec());
    };
    let cell = match kind {
        "nvarchar(100)" => {
            let text = utf16le(text);
            let mut cell = u16::try_from(text.len())?.to_le_bytes().to_vec();
            cell.extend(text);
            return Ok(cell);
        }
        "int" => text.parse::<i32>()?.to_le_bytes().to_vec(),
        "bigint" => text.parse::<i64>()?.to_le_bytes().to_vec(),
        "float" => text.parse::<f64>()?.to_le_bytes().to_vec(),
        "bit" => vec![text.parse()?],
        "date" => days(text.parse()?)?.to_vec(),
        "datetime2(0)" => {
            let time = NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S")?;
            let [a, b, c, _] = time.num_seconds_from_midnight().to_le_bytes();
            [[a, b, c], days(time.date())?].concat()
        }
        "uniqueidentifier" => text.parse::<Uuid>()?.to_bytes_le().to_vec(),
        other => return Err(format!("no SQL Server type {other}").into()),
    };
    Ok([vec![u8::try_from(cell.len())?], cell].concat())
}

fn sql_server_answer(asked: &JsValue) -> TestResult<TdsFakeAnswer> {
    let (columns, rows) = given_rows(asked)?;
    let types: TestResult<Vec<TdsFakeCol>> = columns
        .iter()
        .map(|(name, kind)| {
            Ok(TdsFakeCol {
                name: name.clone(),
                type_info: sql_server_type(kind)?,
            })
        })
        .collect();
    let rows: TestResult<Vec<Vec<Vec<u8>>>> = rows
        .iter()
        .map(|row| {
            let cells = row.iter().zip(&columns);
            let cells = cells.map(|(cell, (_, kind))| sql_server_cell(kind, cell.as_deref()));
            cells.collect()
        })
        .collect();
    Ok(TdsFakeAnswer::Rows(types?, rows?))
}

#[tokio::test]
async fn mysql_and_sql_server_are_drawn_as_they_answer() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::over(&pool, None);
    let reference = reference()?;

    let of_mysql = source_of(&reference, "MySQL")?.clone();
    let mysql = start_fake_mysql(Arc::new(move |sql: &str| {
        let answer = asked_by(&of_mysql, sql).map(mysql_answer);
        answer.map_or(FakeAnswer::Done, |answer| {
            answer.unwrap_or_else(|error| FakeAnswer::Error(1064, error.to_string()))
        })
    }))
    .await?;
    let of_sql_server = source_of(&reference, "Microsoft SQL Server")?.clone();
    let sql_server = start_fake_mssql(Arc::new(move |sql: &str| {
        let answer = asked_by(&of_sql_server, sql).map(sql_server_answer);
        answer.map_or(TdsFakeAnswer::Done, |answer| {
            answer.unwrap_or_else(|error| TdsFakeAnswer::Error(50_000, error.to_string()))
        })
    }))
    .await?;

    let at = |server: &RunningFake| {
        json!({
            "databaseHost": "127.0.0.1", "databasePort": server.addr.port(),
            "databaseName": "shop", "username": "reader", "password": "made-up",
        })
    };
    for (kind, columns) in [
        ("MySQL", at(&mysql)),
        ("Microsoft SQL Server", at(&sql_server)),
    ] {
        let source = source_of(&reference, kind)?;
        let id = project.data_source(kind, columns).await?;
        for (name, result_kind) in KINDS {
            let asked = &source[name];
            let result = project.result(&reference, &id, asked, result_kind).await?;
            assert_eq!(
                result,
                js_json::stringify(&asked["answer"]),
                "{kind} {name}"
            );
        }
    }
    Ok(())
}

/// The project's own metrics on its dashboards, and on a public one: a chart's series by the
/// labels its legend draws, a value and a gauge without labels, and a table in the order and
/// the length the tile or its visitor chose.
#[tokio::test]
async fn the_projects_own_metrics_are_drawn_on_every_tile_and_on_public_dashboards() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (database, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let mut settings = ClickHouseConfig::new(database.server().base_url.clone());
    settings.database = database.database().to_string();
    settings.username = database.server().username.clone();
    settings.password = database.server().password.clone();
    let project = Project::over(&pool, Some((&settings, client.clone())));
    let reference = reference()?;
    let metrics = source_of(&reference, "oneuptime-metrics")?;

    let service = Uuid::new_v4().to_string();
    let of_the_project = json!({ "_id": service, "projectId": project.id, "name": "Shop" });
    project.store.seed_row("Service", of_the_project).await?;
    let now = Utc::now();
    let mut points = String::new();
    for given in metrics["timeSeries"]["given"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let at: DateTime<Utc> = text_of(&given["at"])?.parse()?;
        let point = json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project.id,
            "primaryEntityId": service,
            "primaryEntityType": "OpenTelemetry",
            "name": "orders_open",
            "metricPointType": "Gauge",
            "time": format_clickhouse_datetime64(at),
            "timeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
            "attributes": Value::from(given["labels"].clone()),
            "value": Value::from(given["value"].clone()),
            "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
            "createdAt": format_clickhouse_datetime(now),
        });
        points.push_str(&point.to_string());
        points.push('\n');
    }
    client
        .insert_json_each_row_bytes("MetricItemV3Local", points.as_bytes())
        .await?;

    // The last is the one series that opened an incident of a monitor.
    for (name, result_kind) in KINDS.into_iter().chain([("oneSeries", "TimeSeries")]) {
        let asked = &metrics[name];
        let result = project.result(&reference, "oneuptime-metrics", asked, result_kind);
        assert_eq!(
            result.await?,
            js_json::stringify(&asked["answer"]),
            "{name}"
        );
    }

    // The same query in each tile of a public dashboard.
    let query = text_of(&metrics["timeSeries"]["query"])?;
    let tiles = metrics["publicTiles"].as_array().unwrap_or_default();
    let mut components = Vec::new();
    for tile in tiles {
        let kind = text_of(&tile["componentType"])?;
        let query = json!({
            "dataSourceId": "oneuptime-metrics",
            "query": query,
            "legend": Value::from(tile["legend"].clone()),
        });
        let mut arguments = json!({
            "sort": Value::from(tile["sort"].clone()),
            "maxRows": Value::from(tile["maxRows"].clone()),
        });
        if kind == "DataSourceChart" {
            arguments["queries"] = json!([query]);
        } else {
            arguments["query"] = query;
        }
        components.push(json!({
            "componentId": Uuid::new_v4().to_string(),
            "componentType": kind,
            "arguments": arguments,
        }));
    }
    let dashboard = Uuid::new_v4().to_string();
    let drawn = json!({
        "_id": dashboard, "projectId": project.id, "name": "Orders", "isPublicDashboard": true,
        "isArchived": false, "enableMasterPassword": false, "requireSignIn": false,
        "dashboardViewConfig": { "components": components },
    });
    project.store.seed_row("Dashboard", drawn).await?;
    let uri = format!("/api/dashboard/promql-query/{dashboard}");
    for (tile, component) in tiles.iter().zip(&components) {
        let mut body = Value::from(metrics["publicWindow"].clone());
        body["componentId"] = component["componentId"].clone();
        body["queryIndex"] = json!(0);
        body["widgetSort"] = Value::from(tile["requestedSort"].clone());
        let answer = send_json(&project.router, Method::POST, &uri, &[], &body).await?;
        let kind = match text_of(&tile["componentType"])? {
            "DataSourceTable" => "Table",
            _ => "TimeSeries",
        };
        assert_eq!(
            result_of(answer.status, &answer.body, kind)?,
            js_json::stringify(&tile["answer"]),
            "{component}"
        );
    }
    Ok(())
}
