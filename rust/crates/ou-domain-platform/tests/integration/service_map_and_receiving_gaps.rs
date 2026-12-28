//! The Service Map's details (`POST /api/telemetry/service-dependency-timeseries`,
//! `POST /api/telemetry/service-operational-status`) and the receiving gaps
//! (`POST /api/receiving-gaps`), answered from a PostgreSQL and a ClickHouse
//! database of the test's own, as Node answers them: from the project's
//! services, spans, incidents, alerts and the instance's receiving ledger,
//! to whom may read them and no one else.
use crate::common;
use crate::common::{
    api_key_headers, member_headers, outsider_headers, resolver, send, send_json, user_headers,
    HttpResponse, TestResult,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{UserPermission, UserTenantAccessPermission};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::testing::TwinStore;
use ou_jobs::PgJobQueue;
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const TIMESERIES: &str = "/api/telemetry/service-dependency-timeseries";
const STATUS: &str = "/api/telemetry/service-operational-status";
const RECEIVING_GAPS: &str = "/api/receiving-gaps";

/// The platform's router over `pool`, reading spans from `clickhouse` when
/// there is one, with the clock at `now`.
fn platform_over(
    pool: &PgPool,
    clickhouse: Option<&TestClickHouseDatabase>,
    now: Option<DateTime<Utc>>,
) -> (Router, Arc<TwinStore>) {
    let mut config = PlatformConfig::default();
    if let Some(db) = clickhouse {
        let mut ch = ClickHouseConfig::new(db.server().base_url.clone());
        ch.database = db.database().to_string();
        ch.username = db.server().username.clone();
        ch.password = db.server().password.clone();
        config = config.with_clickhouse(ch);
    }
    config.set_now(now);
    let store = TwinStore::over(pool.clone(), &config);
    let state = PlatformDomainState::with_components(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    )
    .with_receiving_coverage(ReceivingCoverage::new(pool.clone()).without_cache());
    (common::router(Arc::new(state)), store)
}

async fn post(
    router: &Router,
    uri: &str,
    headers: &[(&str, &str)],
    body: &Value,
) -> TestResult<HttpResponse> {
    send_json(router, Method::POST, uri, headers, body).await
}

/// What a route threw: its status and `{ error }`.
fn error_of(response: &HttpResponse) -> TestResult<(StatusCode, Value)> {
    Ok((response.status, response.json()?["error"].clone()))
}

fn thrown(status: StatusCode, message: &str) -> (StatusCode, Value) {
    (status, json!(message))
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The session of a member of `project` holding `rows`.
fn session_holding(user: &str, project: &str, rows: Vec<UserPermission>) -> Vec<(String, String)> {
    let headers: Vec<(String, String)> = member_headers(user, project, "ReadService")
        .into_iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    resolver().set_user_tenant_permissions(
        user,
        project,
        UserTenantAccessPermission {
            permissions: rows,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    headers
}

fn borrowed(headers: &[(String, String)]) -> Vec<(&str, &str)> {
    headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect()
}

fn labelled(permission: &str, label: &str) -> UserPermission {
    UserPermission {
        label_ids: vec![label.to_string()],
        ..UserPermission::allow(permission)
    }
}

async fn seed_service(store: &TwinStore, project: &str, name: &str) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    store
        .seed_row(
            "Service",
            json!({ "_id": id, "projectId": project, "name": name }),
        )
        .await?;
    Ok(id)
}

async fn seed_label(store: &TwinStore, project: &str, services: &[&str]) -> TestResult<String> {
    let label = Uuid::new_v4().to_string();
    store
        .seed_row(
            "Label",
            json!({ "_id": label, "projectId": project, "name": "Team A", "color": "#000000" }),
        )
        .await?;
    for service in services {
        store
            .seed_row(
                "ServiceLabel",
                json!({ "serviceId": service, "labelId": label }),
            )
            .await?;
    }
    Ok(label)
}

// ============================================================================
// The series of calls between two services
// ============================================================================

/// One span, as the ingest writes it.
struct Span<'a> {
    project: &'a str,
    service: &'a str,
    kind: &'a str,
    trace: &'a str,
    span: &'a str,
    parent: Option<&'a str>,
    start: DateTime<Utc>,
    duration_ms: i64,
    status: i32,
    kept_until: DateTime<Utc>,
}

impl Span<'_> {
    fn row(&self, now: DateTime<Utc>) -> Value {
        let end = self.start + Duration::milliseconds(self.duration_ms);
        let nanos = |at: DateTime<Utc>| at.timestamp_nanos_opt().unwrap_or_default();
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": self.project,
            "primaryEntityId": self.service,
            "primaryEntityType": "OpenTelemetry",
            "startTime": format_clickhouse_datetime64(self.start),
            "endTime": format_clickhouse_datetime64(end),
            "startTimeUnixNano": nanos(self.start),
            "endTimeUnixNano": nanos(end),
            "durationUnixNano": self.duration_ms * 1_000_000,
            "traceId": self.trace,
            "spanId": self.span,
            "parentSpanId": self.parent,
            "sessionId": "",
            "kind": self.kind,
            "statusCode": self.status,
            "hasException": false,
            "isRootSpan": self.parent.is_none(),
            "attributes": {},
            "retentionDate": format_clickhouse_datetime(self.kept_until),
            "createdAt": format_clickhouse_datetime(now),
        })
    }
}

/// A call from one service to another, as the two spans of its trace: the
/// caller's, and the callee's whose parent it is.
struct Call<'a> {
    trace: &'a str,
    caller: (&'a str, &'a str),
    callee: (&'a str, &'a str),
    at: DateTime<Utc>,
    callee_ms: i64,
    callee_status: i32,
}

/// A call in `trace` from `caller` to `callee`, each a service and the kind
/// of its span, handled in `callee_ms` with `callee_status`.
fn call<'a>(
    trace: &'a str,
    caller: (&'a str, &'a str),
    callee: (&'a str, &'a str),
    at: DateTime<Utc>,
    callee_ms: i64,
    callee_status: i32,
) -> Call<'a> {
    Call {
        trace,
        caller,
        callee,
        at,
        callee_ms,
        callee_status,
    }
}

impl Call<'_> {
    /// Its spans in `project`, kept until `kept_until`.
    fn rows(&self, project: &str, kept_until: DateTime<Utc>, now: DateTime<Utc>) -> [Value; 2] {
        let caller_span = format!("{}-caller", self.trace);
        let callee_span = format!("{}-callee", self.trace);
        [
            Span {
                project,
                service: self.caller.0,
                kind: self.caller.1,
                trace: self.trace,
                span: &caller_span,
                parent: None,
                start: self.at,
                duration_ms: self.callee_ms + 5,
                status: 0,
                kept_until,
            }
            .row(now),
            Span {
                project,
                service: self.callee.0,
                kind: self.callee.1,
                trace: self.trace,
                span: &callee_span,
                parent: Some(&caller_span),
                start: self.at,
                duration_ms: self.callee_ms,
                status: self.callee_status,
                kept_until,
            }
            .row(now),
        ]
    }
}

async fn insert_spans(ch: &ClickHouseClient, rows: &[Value]) -> TestResult {
    let mut ndjson = String::new();
    for row in rows {
        ndjson.push_str(&row.to_string());
        ndjson.push('\n');
    }
    ch.insert_json_each_row_bytes("SpanItemV3Local", ndjson.as_bytes())
        .await?;
    Ok(())
}

/// The bucket starts of a series, to the second.
fn bucket_starts(body: &Value) -> Vec<String> {
    body["buckets"]
        .as_array()
        .map(|buckets| {
            buckets
                .iter()
                .map(|bucket| {
                    bucket["bucketStart"]
                        .as_str()
                        .unwrap_or_default()
                        .chars()
                        .take(19)
                        .collect()
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A bucket's numbers.
fn bucket_numbers(body: &Value) -> Vec<Value> {
    body["buckets"]
        .as_array()
        .map(|buckets| {
            buckets
                .iter()
                .map(|bucket| {
                    json!({
                        "callCount": bucket["callCount"],
                        "errorCount": bucket["errorCount"],
                        "avgDurationMs": bucket["avgDurationMs"],
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn the_dependency_series_counts_the_calls_between_two_services_from_their_spans() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (router, store) = platform_over(&pool, Some(&ch_db), None);

    let project = Uuid::new_v4().to_string();
    let other_project = Uuid::new_v4().to_string();
    let gateway = seed_service(&store, &project, "API Gateway").await?;
    let orders = seed_service(&store, &project, "Orders").await?;
    let payments = seed_service(&store, &project, "Payments").await?;
    seed_service(&store, &other_project, "Billing").await?;

    let now = Utc::now();
    // A minute that starts a two-minute bucket, 40 minutes ago.
    let base =
        DateTime::from_timestamp((now.timestamp() - 40 * 60) / 120 * 120, 0).ok_or("base")?;
    let at = |seconds: i64| base + Duration::seconds(seconds);
    let kept = now + Duration::days(30);
    let (client, server) = ("SPAN_KIND_CLIENT", "SPAN_KIND_SERVER");
    let (producer, consumer) = ("SPAN_KIND_PRODUCER", "SPAN_KIND_CONSUMER");
    let internal = "SPAN_KIND_INTERNAL";
    let calls = [
        // Two calls in the first minute, one of which failed.
        call(
            "t-a",
            (gateway.as_str(), client),
            (orders.as_str(), server),
            at(5),
            100,
            2,
        ),
        call(
            "t-b",
            (gateway.as_str(), client),
            (orders.as_str(), server),
            at(20),
            50,
            1,
        ),
        // One in the next, taken from a queue.
        call(
            "t-c",
            (gateway.as_str(), producer),
            (orders.as_str(), consumer),
            at(70),
            30,
            0,
        ),
        // Another service's call is not the gateway's.
        call(
            "t-d",
            (payments.as_str(), client),
            (orders.as_str(), server),
            at(30),
            900,
            2,
        ),
        // An internal span makes no call.
        call(
            "t-e",
            (gateway.as_str(), internal),
            (orders.as_str(), server),
            at(30),
            900,
            2,
        ),
        // A client span of the callee is not where it handles a call.
        call(
            "t-f",
            (gateway.as_str(), client),
            (orders.as_str(), client),
            at(30),
            900,
            2,
        ),
        // A call outside the range.
        call(
            "t-g",
            (gateway.as_str(), client),
            (orders.as_str(), server),
            at(15 * 60),
            900,
            2,
        ),
    ];
    let mut rows: Vec<Value> = calls
        .iter()
        .flat_map(|call| call.rows(&project, kept, now))
        .collect();
    // The same services' ids in another project's spans.
    rows.extend(
        call(
            "t-h",
            (gateway.as_str(), client),
            (orders.as_str(), server),
            at(40),
            900,
            2,
        )
        .rows(&other_project, kept, now),
    );
    // A call whose spans are past their retention.
    rows.extend(
        call(
            "t-i",
            (gateway.as_str(), client),
            (orders.as_str(), server),
            at(45),
            900,
            2,
        )
        .rows(&project, now - Duration::days(1), now),
    );
    insert_spans(&ch, &rows).await?;

    let owner = Uuid::new_v4().to_string();
    let owner_headers = user_headers(&owner, &project);
    let minute = |seconds: i64| at(seconds).format("%Y-%m-%d %H:%M:%S").to_string();
    let request = json!({
        // The map writes its names in lower case; the white space around a
        // name is not part of it.
        "callerServiceName": "api gateway",
        "calleeServiceName": " ORDERS ",
        "startTime": iso(at(-10 * 60)),
        "endTime": iso(at(10 * 60)),
    });

    // 20 minutes: a minute a bucket.
    let answer = post(&router, TIMESERIES, &owner_headers, &request).await?;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.text());
    let body = answer.json()?;
    assert_eq!(body["bucketSeconds"], json!(60));
    assert_eq!(body["callerServiceId"], json!(gateway));
    assert_eq!(body["calleeServiceId"], json!(orders));
    assert_eq!(body["truncated"], json!(false));
    assert_eq!(bucket_starts(&body), vec![minute(0), minute(60)]);
    assert_eq!(
        bucket_numbers(&body),
        vec![
            json!({ "callCount": 2, "errorCount": 1, "avgDurationMs": 75 }),
            json!({ "callCount": 1, "errorCount": 0, "avgDurationMs": 30 }),
        ]
    );

    // The Dashboard's own bucket, when the range fits in 500 of them.
    let mut by_two_minutes = request.clone();
    by_two_minutes["bucketSeconds"] = json!(120);
    let body = post(&router, TIMESERIES, &owner_headers, &by_two_minutes)
        .await?
        .json()?;
    assert_eq!(body["bucketSeconds"], json!(120));
    assert_eq!(bucket_starts(&body), vec![minute(0)]);
    assert_eq!(
        bucket_numbers(&body),
        vec![json!({ "callCount": 3, "errorCount": 1, "avgDurationMs": 60 })]
    );
    let mut by_a_second = request.clone();
    by_a_second["bucketSeconds"] = json!(1);
    let body = post(&router, TIMESERIES, &owner_headers, &by_a_second)
        .await?
        .json()?;
    assert_eq!(
        body["bucketSeconds"],
        json!(60),
        "1,200 one-second buckets is too many"
    );

    // The project's key reads the same.
    let key = api_key_headers(&project);
    let body = post(&router, TIMESERIES, &key, &request).await?.json()?;
    assert_eq!(bucket_starts(&body), vec![minute(0), minute(60)]);

    // The other way round there are no calls.
    let mut reversed = request.clone();
    reversed["callerServiceName"] = json!("Orders");
    reversed["calleeServiceName"] = json!("API Gateway");
    let body = post(&router, TIMESERIES, &owner_headers, &reversed)
        .await?
        .json()?;
    assert_eq!(body["buckets"], json!([]));
    assert_eq!(body["callerServiceId"], json!(orders));

    // A name no service of the project has, and another project's service.
    let mut unknown = request.clone();
    unknown["calleeServiceName"] = json!("Inventory");
    assert_eq!(
        error_of(&post(&router, TIMESERIES, &owner_headers, &unknown).await?)?,
        thrown(
            StatusCode::BAD_REQUEST,
            "Service \"Inventory\" was not found"
        )
    );
    let mut elsewhere = request.clone();
    elsewhere["callerServiceName"] = json!("Billing");
    assert_eq!(
        error_of(&post(&router, TIMESERIES, &owner_headers, &elsewhere).await?)?,
        thrown(StatusCode::BAD_REQUEST, "Service \"Billing\" was not found")
    );

    // The other project's owner reads none of this project's spans.
    let stranger = Uuid::new_v4().to_string();
    user_headers(&stranger, &other_project);
    let refused = post(
        &router,
        TIMESERIES,
        &outsider_headers(&stranger, &project),
        &request,
    )
    .await?;
    assert!(
        refused.status.is_client_error() && refused.json()?.get("buckets").is_none(),
        "{} {:?}",
        refused.status,
        refused.text()
    );
    // Nor, naming its own project, this project's services.
    let other_owner = user_headers(&stranger, &other_project);
    assert_eq!(
        error_of(&post(&router, TIMESERIES, &other_owner, &request).await?)?,
        thrown(
            StatusCode::BAD_REQUEST,
            "Service \"api gateway\" was not found"
        )
    );

    // Someone who may read the services but not traces is refused.
    let services_only = Uuid::new_v4().to_string();
    assert_eq!(
        error_of(
            &post(
                &router,
                TIMESERIES,
                &member_headers(&services_only, &project, "ReadService"),
                &request
            )
            .await?
        )?,
        thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to read traces for this project."
        )
    );

    // Someone who may read the traces of labelled services only sees an
    // edge with no calls until both of its services carry their label.
    let label = seed_label(&store, &project, &[orders.as_str()]).await?;
    let narrowed = Uuid::new_v4().to_string();
    let narrowed_headers = session_holding(
        &narrowed,
        &project,
        vec![
            UserPermission::allow("ReadService"),
            labelled("ReadTelemetryServiceTraces", &label),
        ],
    );
    let answer = post(&router, TIMESERIES, &borrowed(&narrowed_headers), &request).await?;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.text());
    let body = answer.json()?;
    assert_eq!(
        body,
        json!({
            "bucketSeconds": 60,
            "callerServiceId": gateway,
            "calleeServiceId": orders,
            "truncated": false,
            "buckets": [],
        })
    );
    store
        .seed_row(
            "ServiceLabel",
            json!({ "serviceId": gateway, "labelId": label }),
        )
        .await?;
    let body = post(&router, TIMESERIES, &borrowed(&narrowed_headers), &request)
        .await?
        .json()?;
    assert_eq!(bucket_starts(&body), vec![minute(0), minute(60)]);

    // What the request says wrong is said back in Node's words.
    for (body, refusal) in [
        (
            json!({ "callerServiceName": "api gateway" }),
            "callerServiceName and calleeServiceName are required",
        ),
        (
            json!({ "callerServiceName": "a", "calleeServiceName": "b", "startTime": "soon" }),
            "startTime is not a valid date",
        ),
        (
            json!({
                "callerServiceName": "a",
                "calleeServiceName": "b",
                "startTime": iso(at(0)),
                "endTime": iso(at(0) + Duration::days(94)),
            }),
            "Time range cannot exceed 93 days",
        ),
    ] {
        assert_eq!(
            error_of(&post(&router, TIMESERIES, &owner_headers, &body).await?)?,
            thrown(StatusCode::BAD_REQUEST, refusal)
        );
    }
    let invalid_json = send(
        &router,
        Method::POST,
        TIMESERIES,
        &[
            owner_headers[0],
            owner_headers[1],
            ("content-type", "application/json"),
        ],
        Some(b"{".to_vec()),
    )
    .await?;
    assert_eq!(
        error_of(&invalid_json)?,
        thrown(StatusCode::BAD_REQUEST, "Invalid JSON body.")
    );
    Ok(())
}

#[tokio::test]
async fn the_dependency_series_says_when_this_server_has_no_clickhouse() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool, None, None);
    let project = Uuid::new_v4().to_string();
    seed_service(&store, &project, "API Gateway").await?;
    seed_service(&store, &project, "Orders").await?;
    let owner = Uuid::new_v4().to_string();
    let now = Utc::now();
    let answer = post(
        &router,
        TIMESERIES,
        &user_headers(&owner, &project),
        &json!({
            "callerServiceName": "API Gateway",
            "calleeServiceName": "Orders",
            "startTime": iso(now - Duration::hours(1)),
            "endTime": iso(now),
        }),
    )
    .await?;
    assert_eq!(
        error_of(&answer)?,
        thrown(
            StatusCode::INTERNAL_SERVER_ERROR,
            "This server is not connected to a ClickHouse database, so it cannot read the services' spans."
        )
    );
    Ok(())
}

#[tokio::test]
async fn without_postgresql_the_service_map_details_say_so_and_no_gaps_are_known() -> TestResult {
    let (state, _) = common::platform();
    let router = common::router(state);
    let project = Uuid::new_v4().to_string();
    let owner = Uuid::new_v4().to_string();
    let headers = user_headers(&owner, &project);
    let now = Utc::now();
    let no_postgres = thrown(
        StatusCode::INTERNAL_SERVER_ERROR,
        "This server is not connected to a PostgreSQL database, so it cannot read the project's services.",
    );
    let series = json!({
        "callerServiceName": "API Gateway",
        "calleeServiceName": "Orders",
        "startTime": iso(now - Duration::hours(1)),
        "endTime": iso(now),
    });
    assert_eq!(
        error_of(&post(&router, TIMESERIES, &headers, &series).await?)?,
        no_postgres
    );
    assert_eq!(
        error_of(
            &post(
                &router,
                STATUS,
                &headers,
                &json!({ "serviceNames": ["api"] })
            )
            .await?
        )?,
        no_postgres
    );
    let answer = post(
        &router,
        RECEIVING_GAPS,
        &headers,
        &json!({ "startsAt": iso(now - Duration::hours(1)), "endsAt": iso(now) }),
    )
    .await?;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(answer.json()?, json!({ "gaps": [] }));
    Ok(())
}

// ============================================================================
// Each service's active incidents and alerts
// ============================================================================

/// A project's states of `table` (`IncidentState` or `AlertState`): created,
/// acknowledged and resolved, in that order.
async fn seed_states(store: &TwinStore, table: &str, project: &str) -> TestResult<[String; 3]> {
    let mut ids = Vec::new();
    for (order, name, flag) in [
        (1, "Created", "isCreatedState"),
        (2, "Acknowledged", "isAcknowledgedState"),
        (3, "Resolved", "isResolvedState"),
    ] {
        let id = Uuid::new_v4().to_string();
        let mut row = json!({
            "_id": id,
            "projectId": project,
            "name": name,
            "color": "#000000",
            "order": order,
        });
        row[flag] = json!(true);
        store.seed_row(table, row).await?;
        ids.push(id);
    }
    let [created, acknowledged, resolved]: [String; 3] =
        ids.try_into().map_err(|_| "three states")?;
    Ok([created, acknowledged, resolved])
}

async fn seed_severity(
    store: &TwinStore,
    table: &str,
    project: &str,
    name: &str,
    color: &str,
    order: i64,
) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    store
        .seed_row(
            table,
            json!({ "_id": id, "projectId": project, "name": name, "color": color, "order": order }),
        )
        .await?;
    Ok(id)
}

/// An incident or alert, linked to `services`, created `minutes_ago`.
struct Record<'a> {
    table: &'a str,
    project: &'a str,
    title: &'a str,
    state: &'a str,
    severity: &'a str,
    services: &'a [&'a str],
    minutes_ago: i64,
}

/// An incident (`table` "Incident") or alert in `project`, in `state` with
/// `severity`.
fn record<'a>(
    table: &'a str,
    project: &'a str,
    title: &'a str,
    (state, severity): (&'a str, &'a str),
    services: &'a [&'a str],
    minutes_ago: i64,
) -> Record<'a> {
    Record {
        table,
        project,
        title,
        state,
        severity,
        services,
        minutes_ago,
    }
}

async fn seed_record(store: &TwinStore, record: &Record<'_>) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    let (state, severity, join, fk) = if record.table == "Incident" {
        (
            "currentIncidentStateId",
            "incidentSeverityId",
            "IncidentService",
            "incidentId",
        )
    } else {
        (
            "currentAlertStateId",
            "alertSeverityId",
            "AlertService",
            "alertId",
        )
    };
    let created_at = iso(Utc::now() - Duration::minutes(record.minutes_ago));
    let mut row = json!({
        "_id": id,
        "projectId": record.project,
        "title": record.title,
        "createdAt": created_at,
        "updatedAt": created_at,
    });
    row[state] = json!(record.state);
    row[severity] = json!(record.severity);
    store.seed_row(record.table, row).await?;
    for service in record.services {
        let mut link = json!({ "serviceId": service });
        link[fk] = json!(id);
        store.seed_row(join, link).await?;
    }
    Ok(id)
}

fn item(id: &str, title: &str, severity: &str, color: &str) -> Value {
    json!({ "id": id, "title": title, "severityName": severity, "severityColor": color })
}

#[tokio::test]
async fn the_operational_status_counts_each_services_active_incidents_and_alerts() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool, None, None);

    let project = Uuid::new_v4().to_string();
    let gateway = seed_service(&store, &project, "API Gateway").await?;
    let orders = seed_service(&store, &project, "Orders").await?;
    let quiet = seed_service(&store, &project, "Quiet").await?;
    let [created, acknowledged, resolved] = seed_states(&store, "IncidentState", &project).await?;
    let critical = seed_severity(
        &store,
        "IncidentSeverity",
        &project,
        "Critical",
        "#FF0000",
        1,
    )
    .await?;
    let minor = seed_severity(&store, "IncidentSeverity", &project, "Minor", "#FFFF00", 3).await?;
    let [alert_created, _, alert_resolved] = seed_states(&store, "AlertState", &project).await?;
    let high = seed_severity(&store, "AlertSeverity", &project, "High", "#FF8800", 1).await?;

    let (incidents, alerts) = ("Incident", "Alert");
    let slow = seed_record(
        &store,
        &record(
            incidents,
            &project,
            "Slow orders",
            (&acknowledged, &minor),
            &[orders.as_str(), gateway.as_str()],
            50,
        ),
    )
    .await?;
    let down = seed_record(
        &store,
        &record(
            incidents,
            &project,
            "Checkout down",
            (&created, &critical),
            &[orders.as_str()],
            40,
        ),
    )
    .await?;
    seed_record(
        &store,
        &record(
            incidents,
            &project,
            "Old outage",
            (&resolved, &critical),
            &[orders.as_str()],
            30,
        ),
    )
    .await?;
    let mut gateway_minors = Vec::new();
    for minutes_ago in 1..=5 {
        let title = format!("Gateway hiccup {minutes_ago}");
        let id = seed_record(
            &store,
            &record(
                incidents,
                &project,
                &title,
                (&created, &minor),
                &[gateway.as_str()],
                minutes_ago,
            ),
        )
        .await?;
        gateway_minors.push(item(&id, &title, "Minor", "#FFFF00"));
    }
    let error_rate = seed_record(
        &store,
        &record(
            alerts,
            &project,
            "Error rate high",
            (&alert_created, &high),
            &[gateway.as_str()],
            20,
        ),
    )
    .await?;
    seed_record(
        &store,
        &record(
            alerts,
            &project,
            "Latency high",
            (&alert_resolved, &high),
            &[gateway.as_str()],
            10,
        ),
    )
    .await?;

    // Another project's records on a service of the same name.
    let other_project = Uuid::new_v4().to_string();
    let their_orders = seed_service(&store, &other_project, "Orders").await?;
    let [their_created, _, _] = seed_states(&store, "IncidentState", &other_project).await?;
    let their_critical = seed_severity(
        &store,
        "IncidentSeverity",
        &other_project,
        "Critical",
        "#FF0000",
        1,
    )
    .await?;
    seed_record(
        &store,
        &record(
            incidents,
            &other_project,
            "Their outage",
            (&their_created, &their_critical),
            &[their_orders.as_str()],
            5,
        ),
    )
    .await?;

    let owner = Uuid::new_v4().to_string();
    let request = json!({
        "serviceNames": ["orders", "API GATEWAY", "Quiet", "Inventory", "", 7, "orders"],
    });
    let answer = post(&router, STATUS, &user_headers(&owner, &project), &request).await?;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.text());
    let orders_status = json!({
        "serviceName": "orders",
        "serviceId": orders,
        "activeIncidentCount": 2,
        "worstIncidentSeverityName": "Critical",
        "worstIncidentSeverityColor": "#FF0000",
        "incidents": [
            item(&down, "Checkout down", "Critical", "#FF0000"),
            item(&slow, "Slow orders", "Minor", "#FFFF00"),
        ],
        "activeAlertCount": 0,
        "worstAlertSeverityName": null,
        "worstAlertSeverityColor": null,
        "alerts": [],
    });
    // The five most recent of the gateway's six.
    let gateway_incidents = gateway_minors;
    assert_eq!(
        answer.json()?,
        json!({
            "services": [
                orders_status,
                {
                    "serviceName": "API GATEWAY",
                    "serviceId": gateway,
                    "activeIncidentCount": 6,
                    "worstIncidentSeverityName": "Minor",
                    "worstIncidentSeverityColor": "#FFFF00",
                    "incidents": gateway_incidents,
                    "activeAlertCount": 1,
                    "worstAlertSeverityName": "High",
                    "worstAlertSeverityColor": "#FF8800",
                    "alerts": [item(&error_rate, "Error rate high", "High", "#FF8800")],
                },
                {
                    "serviceName": "Quiet",
                    "serviceId": quiet,
                    "activeIncidentCount": 0,
                    "worstIncidentSeverityName": null,
                    "worstIncidentSeverityColor": null,
                    "incidents": [],
                    "activeAlertCount": 0,
                    "worstAlertSeverityName": null,
                    "worstAlertSeverityColor": null,
                    "alerts": [],
                },
                orders_status,
            ],
        })
    );

    // The project's key reads the same; the other project's owner reads
    // its own Orders.
    let key_answer = post(&router, STATUS, &api_key_headers(&project), &request).await?;
    assert_eq!(key_answer.status, StatusCode::OK, "{:?}", key_answer.text());
    assert_eq!(
        key_answer.json()?["services"][1]["activeIncidentCount"],
        json!(6)
    );
    let stranger = Uuid::new_v4().to_string();
    let theirs = post(
        &router,
        STATUS,
        &user_headers(&stranger, &other_project),
        &json!({ "serviceNames": ["orders", "api gateway"] }),
    )
    .await?
    .json()?;
    assert_eq!(theirs["services"].as_array().map(Vec::len), Some(1));
    assert_eq!(theirs["services"][0]["serviceId"], json!(their_orders));
    assert_eq!(theirs["services"][0]["activeIncidentCount"], json!(1));
    assert_eq!(
        theirs["services"][0]["incidents"][0]["title"],
        json!("Their outage")
    );
    // ...and, naming this project, is refused.
    let refused = post(
        &router,
        STATUS,
        &outsider_headers(&stranger, &project),
        &request,
    )
    .await?;
    assert!(
        refused.status.is_client_error() && refused.json()?.get("services").is_none(),
        "{} {:?}",
        refused.status,
        refused.text()
    );

    // A viewer reads it all; the operational resources' reader reads it too.
    let viewer = Uuid::new_v4().to_string();
    let viewed = post(
        &router,
        STATUS,
        &member_headers(&viewer, &project, "Viewer"),
        &request,
    )
    .await?;
    assert_eq!(viewed.status, StatusCode::OK, "{:?}", viewed.text());
    assert_eq!(viewed.json()?["services"][0], orders_status);
    let operational = Uuid::new_v4().to_string();
    let read = post(
        &router,
        STATUS,
        &member_headers(&operational, &project, "ReadAllOperationalResources"),
        &request,
    )
    .await?;
    assert_eq!(read.status, StatusCode::OK, "{:?}", read.text());

    // Someone who may read the services but not the incidents is refused the
    // incidents, in the read's words.
    let services_only = Uuid::new_v4().to_string();
    let refused = post(
        &router,
        STATUS,
        &member_headers(&services_only, &project, "ReadService"),
        &request,
    )
    .await?;
    assert_eq!(
        refused.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{:?}",
        refused.text()
    );
    assert!(
        refused.json()?["error"]
            .as_str()
            .is_some_and(|message| message.contains("ncident")),
        "{:?}",
        refused.text()
    );

    // Someone who may read only labelled services sees only those.
    let label = seed_label(&store, &project, &[orders.as_str()]).await?;
    let narrowed = Uuid::new_v4().to_string();
    let narrowed_headers = session_holding(
        &narrowed,
        &project,
        vec![
            labelled("ReadService", &label),
            UserPermission::allow("IncidentViewer"),
            UserPermission::allow("AlertViewer"),
        ],
    );
    let answer = post(&router, STATUS, &borrowed(&narrowed_headers), &request).await?;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.text());
    let names: Vec<Value> = answer.json()?["services"]
        .as_array()
        .map(|services| services.iter().map(|s| s["serviceName"].clone()).collect())
        .unwrap_or_default();
    assert_eq!(names, vec![json!("orders"), json!("orders")]);

    // What the request says wrong is said back in Node's words.
    for body in [
        json!({}),
        json!({ "serviceNames": [] }),
        json!({ "serviceNames": "orders" }),
    ] {
        assert_eq!(
            error_of(&post(&router, STATUS, &user_headers(&owner, &project), &body).await?)?,
            thrown(StatusCode::BAD_REQUEST, "serviceNames is required")
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_project_whose_states_have_no_resolved_one_has_no_active_incidents() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(&pool, None, None);
    let project = Uuid::new_v4().to_string();
    let orders = seed_service(&store, &project, "Orders").await?;
    let open = Uuid::new_v4().to_string();
    store
        .seed_row(
            "IncidentState",
            json!({ "_id": open, "projectId": project, "name": "Open", "color": "#000", "order": 1, "isCreatedState": true }),
        )
        .await?;
    let critical =
        seed_severity(&store, "IncidentSeverity", &project, "Critical", "#F00", 1).await?;
    seed_record(
        &store,
        &record(
            "Incident",
            &project,
            "Outage",
            (&open, &critical),
            &[orders.as_str()],
            1,
        ),
    )
    .await?;
    let owner = Uuid::new_v4().to_string();
    let body = post(
        &router,
        STATUS,
        &user_headers(&owner, &project),
        &json!({ "serviceNames": ["Orders"] }),
    )
    .await?
    .json()?;
    assert_eq!(body["services"][0]["serviceId"], json!(orders));
    assert_eq!(body["services"][0]["activeIncidentCount"], json!(0));
    assert_eq!(body["services"][0]["incidents"], json!([]));
    Ok(())
}

// ============================================================================
// When OneUptime itself was not receiving data
// ============================================================================

async fn seed_receiving_period(
    pool: &PgPool,
    started_at: DateTime<Utc>,
    last_receiving_at: DateTime<Utc>,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "InstanceReceivingPeriod" ("startedAt", "lastReceivingAt", "version")
           VALUES ($1, $2, 1)"#,
    )
    .bind(started_at)
    .bind(last_receiving_at)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn the_receiving_gaps_are_read_from_the_instances_ledgers_and_backlog() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = DateTime::from_timestamp(Utc::now().timestamp(), 0).ok_or("now")?;
    let ago = |minutes: i64| now - Duration::minutes(minutes);
    let (router, _store) = platform_over(&pool, None, Some(now));

    // Receiving for 20 minutes, then nothing for 20, then again until now.
    seed_receiving_period(&pool, ago(60), ago(40)).await?;
    seed_receiving_period(&pool, ago(20), now - Duration::seconds(30)).await?;
    // Two minutes of data lost on the way in.
    sqlx::query(
        r#"INSERT INTO "InstanceIngestLossPeriod" ("startedAt", "lastLostAt", "lostBatches", "version")
           VALUES ($1, $2, 3, 1)"#,
    )
    .bind(ago(10))
    .bind(ago(8))
    .execute(&pool)
    .await?;
    // Telemetry waiting five minutes to be stored.
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "created_at", "updated_at")
           VALUES ('Telemetry', '{}'::jsonb, 'queued', $1, $1)"#,
    )
    .bind(ago(5))
    .execute(&pool)
    .await?;

    let project = Uuid::new_v4().to_string();
    let owner = Uuid::new_v4().to_string();
    let owner_headers = user_headers(&owner, &project);
    let gap = |from: DateTime<Utc>, to: DateTime<Utc>, reason: &str| json!({ "startsAt": iso(from), "endsAt": iso(to), "reason": reason });
    let answer = post(
        &router,
        RECEIVING_GAPS,
        &owner_headers,
        &json!({ "startsAt": iso(ago(90)), "endsAt": iso(now) }),
    )
    .await?;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.text());
    assert_eq!(
        answer.json()?,
        json!({
            "gaps": [
                gap(ago(40), ago(20), "NotReceiving"),
                gap(ago(20), ago(18), "Reconnecting"),
                gap(ago(10), ago(8), "NotReceiving"),
                gap(ago(5), now, "CatchingUp"),
            ],
        })
    );

    // Clipped to the window asked about, which may be given in milliseconds.
    let answer = post(
        &router,
        RECEIVING_GAPS,
        &api_key_headers(&project),
        &json!({ "startsAt": ago(30).timestamp_millis(), "endsAt": iso(ago(19)) }),
    )
    .await?;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.text());
    assert_eq!(
        answer.json()?,
        json!({
            "gaps": [
                gap(ago(30), ago(20), "NotReceiving"),
                gap(ago(20), ago(19), "Reconnecting"),
            ],
        })
    );

    // While the ledgers cannot be read, that is what is said, and not that there was no gap.
    let window = json!({ "startsAt": iso(ago(90)), "endsAt": iso(now) });
    let rename = r#"ALTER TABLE "InstanceReceivingPeriod" RENAME TO "Away""#;
    sqlx::query(rename).execute(&pool).await?;
    let unread = post(&router, RECEIVING_GAPS, &owner_headers, &window).await?;
    assert_eq!(
        unread.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{:?}",
        unread.text()
    );
    let rename = r#"ALTER TABLE "Away" RENAME TO "InstanceReceivingPeriod""#;
    sqlx::query(rename).execute(&pool).await?;

    // A viewer may read the project's metrics; someone who may only read its
    // services may not, and someone of no project is refused.
    let viewer = Uuid::new_v4().to_string();
    let viewed = post(
        &router,
        RECEIVING_GAPS,
        &member_headers(&viewer, &project, "Viewer"),
        &window,
    )
    .await?;
    assert_eq!(viewed.status, StatusCode::OK);
    assert_eq!(viewed.json()?["gaps"].as_array().map(Vec::len), Some(4));
    let services_only = Uuid::new_v4().to_string();
    assert_eq!(
        error_of(
            &post(
                &router,
                RECEIVING_GAPS,
                &member_headers(&services_only, &project, "ReadService"),
                &window
            )
            .await?
        )?,
        thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to read metrics for this project."
        )
    );
    let stranger = Uuid::new_v4().to_string();
    let refused = post(
        &router,
        RECEIVING_GAPS,
        &outsider_headers(&stranger, &project),
        &window,
    )
    .await?;
    assert!(
        refused.status.is_client_error() && refused.json()?.get("gaps").is_none(),
        "{} {:?}",
        refused.status,
        refused.text()
    );
    let anonymous = post(
        &router,
        RECEIVING_GAPS,
        &[("tenantid", project.as_str())],
        &window,
    )
    .await?;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    let projectless = post(&router, RECEIVING_GAPS, &owner_headers[..1], &window).await?;
    assert_eq!(
        error_of(&projectless)?,
        thrown(StatusCode::BAD_REQUEST, "Project not found in request")
    );

    // What the request says wrong is said back in Node's words.
    for (body, refusal) in [
        (json!({}), "startsAt is required."),
        (
            json!({ "startsAt": "soon" }),
            "startsAt is not a valid date.",
        ),
        (json!({ "startsAt": iso(now) }), "endsAt is required."),
        (
            json!({ "startsAt": iso(now), "endsAt": iso(ago(1)) }),
            "endsAt must be after startsAt.",
        ),
        (
            json!({ "startsAt": iso(now - Duration::days(401)), "endsAt": iso(now) }),
            "The window can be at most 400 days long.",
        ),
    ] {
        assert_eq!(
            error_of(&post(&router, RECEIVING_GAPS, &owner_headers, &body).await?)?,
            thrown(StatusCode::BAD_REQUEST, refusal)
        );
    }
    Ok(())
}
