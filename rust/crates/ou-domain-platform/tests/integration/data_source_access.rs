//! Who reads a data source and the project's own metrics through `/api/data-source/test` and
//! `/api/data-source/query`: the people whose role reads them, for the services they may read,
//! from a PostgreSQL and a ClickHouse database of the test's own; and which PostgreSQL server
//! is given the data source's user name and password.
use crate::common;
use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use crate::common::trial::{add_a_card, NoCardOnFile};
use crate::common::{
    member_headers, outsider_headers, resolver, send_json, user_headers, HttpResponse, TestResult,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::ClickHouseConfig;
use ou_db_pg::trial_features::{NothingHeldBack, TrialFeatureGate};
use ou_db_pg::{PermissionScope, UserPermission, UserTenantAccessPermission};
use ou_domain_platform::live_data_source::LiveDataSourceExecutor;
use ou_domain_platform::state::{
    DataSourceExecutor, DataSourceRecord, InMemoryDataSourceExecutor, InMemoryHealthProbe,
    InMemoryOAuthProvider, PlatformConfig, PlatformDomainState, PlatformStore,
};
use ou_domain_platform::testing::TwinStore;
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_http_kit::testing::{run_again, TestCa};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use uuid::Uuid;

const TEST: &str = "/api/data-source/test";
const QUERY: &str = "/api/data-source/query";
const NOT_FOUND: &str = "Data source not found, or you do not have access to it.";
const METRICS_REFUSED: &str = "You do not have permission to read this project's metrics. Ask a Project Owner or Project Admin for a role that reads telemetry.";

fn platform_over(
    pool: &PgPool,
    config: PlatformConfig,
    executor: Arc<dyn DataSourceExecutor>,
) -> (Router, Arc<TwinStore>) {
    platform_holding_back(pool, config, executor, Arc::new(NothingHeldBack))
}

/// The platform of a server that holds a trial without a card back as `trial_gate` says.
fn platform_holding_back(
    pool: &PgPool,
    config: PlatformConfig,
    executor: Arc<dyn DataSourceExecutor>,
    trial_gate: Arc<dyn TrialFeatureGate>,
) -> (Router, Arc<TwinStore>) {
    let store = TwinStore::over(pool.clone(), &config);
    let state = PlatformDomainState::with_components(
        config,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        executor,
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    )
    .with_trial_gate(trial_gate);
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
fn thrown(response: &HttpResponse) -> TestResult<(StatusCode, Value)> {
    Ok((response.status, response.json()?["error"].clone()))
}

/// A query of the last hour, of the data source `id`.
fn query_of(id: &Value) -> Value {
    let now = Utc::now();
    json!({
        "dataSourceId": id,
        "query": "http_requests_total",
        "startDate": (now - Duration::hours(1)).to_rfc3339(),
        "endDate": now.to_rfc3339(),
        "stepInSeconds": 60,
    })
}

#[tokio::test]
async fn a_data_source_answers_those_whose_role_reads_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_over(
        &pool,
        PlatformConfig::default(),
        Arc::new(InMemoryDataSourceExecutor::default()),
    );
    let project = Uuid::new_v4().to_string();
    let other_project = Uuid::new_v4().to_string();
    let source = Uuid::new_v4().to_string();
    store
        .seed_row(
            "DataSource",
            json!({
                "_id": source,
                "projectId": project,
                "name": "Warehouse",
                "dataSourceType": "PostgreSQL",
                "databaseHost": "db.internal",
            }),
        )
        .await?;

    for permissions in ["ProjectOwner", "Viewer", "ReadDataSource"] {
        let user = Uuid::new_v4().to_string();
        let headers = member_headers(&user, &project, permissions);
        let tested = post(&router, TEST, &headers, &json!({ "dataSourceId": source })).await?;
        assert_eq!(tested.json()?["ok"], true, "{permissions}");
        let queried = post(&router, QUERY, &headers, &query_of(&json!(source))).await?;
        assert_eq!(queried.status, StatusCode::OK, "{permissions}");
    }

    // A role that does not read data sources, whatever else it does.
    for permissions in ["StatusPageAdmin", "TelemetryAdmin", "EditDataSource"] {
        let user = Uuid::new_v4().to_string();
        let headers = member_headers(&user, &project, permissions);
        for (uri, body) in [
            (TEST, json!({ "dataSourceId": source })),
            (QUERY, query_of(&json!(source))),
        ] {
            let answer = post(&router, uri, &headers, &body).await?;
            assert_eq!(
                answer.status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{permissions} {uri} {}",
                answer.text()?
            );
            assert!(answer.json()?["error"].is_string(), "{}", answer.text()?);
        }
    }

    // Another project's data source, one there is none of, and no data source.
    let stranger = Uuid::new_v4().to_string();
    let elsewhere = user_headers(&stranger, &other_project);
    let owner = Uuid::new_v4().to_string();
    let here = user_headers(&owner, &project);
    for (headers, id, message) in [
        (&elsewhere, json!(source), NOT_FOUND),
        (&here, json!(Uuid::new_v4().to_string()), NOT_FOUND),
        (&here, json!("not-an-id"), NOT_FOUND),
        (&here, json!(""), "dataSourceId is required"),
        (&here, Value::Null, "dataSourceId is required"),
    ] {
        for (uri, body) in [
            (TEST, json!({ "dataSourceId": id })),
            (QUERY, query_of(&id)),
        ] {
            assert_eq!(
                thrown(&post(&router, uri, headers, &body).await?)?,
                (StatusCode::BAD_REQUEST, json!(message)),
                "{uri} {id}"
            );
        }
    }
    // Somebody who is not in the project at all.
    let outsider = Uuid::new_v4().to_string();
    let answer = post(
        &router,
        TEST,
        &outsider_headers(&outsider, &project),
        &json!({ "dataSourceId": source }),
    )
    .await?;
    assert!(answer.status.is_client_error(), "{}", answer.text()?);
    Ok(())
}

/// A trial without a card on file, on OneUptime Cloud: a data source it saved before one was asked
/// for is neither tested nor asked.
#[tokio::test]
async fn a_data_source_of_a_trial_without_a_card_is_not_connected_to() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (router, store) = platform_holding_back(
        &pool,
        PlatformConfig::default(),
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(NoCardOnFile),
    );
    let (project, source) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let warehouse = json!({
        "_id": source,
        "projectId": project,
        "name": "Warehouse",
        "dataSourceType": "PostgreSQL",
        "databaseHost": "db.internal",
    });
    store.seed_row("DataSource", warehouse).await?;
    let owner = Uuid::new_v4().to_string();
    let headers = member_headers(&owner, &project, "ProjectOwner");
    let why = json!(add_a_card("data sources"));
    for (uri, body) in [
        (TEST, json!({ "dataSourceId": source })),
        (QUERY, query_of(&json!(source))),
    ] {
        let answer = thrown(&post(&router, uri, &headers, &body).await?)?;
        assert_eq!(answer, (StatusCode::PAYMENT_REQUIRED, why.clone()), "{uri}");
    }
    Ok(())
}

/// The services whose points a query of the project's metrics answered, by the value each
/// was given.
async fn services_answered(
    router: &Router,
    headers: &[(&str, &str)],
    services: Option<&[&str]>,
) -> TestResult<Vec<i64>> {
    let mut body = query_of(&json!("oneuptime-metrics"));
    if let Some(services) = services {
        body["serviceIds"] = json!(services);
    }
    let answer = post(router, QUERY, headers, &body).await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    let mut values: Vec<i64> = answer.json()?["result"]["data"]
        .as_array()
        .ok_or("no points")?
        .iter()
        .filter_map(|point| point["value"].as_f64())
        .map(|value| value as i64)
        .collect();
    values.sort_unstable();
    values.dedup();
    Ok(values)
}

#[tokio::test]
async fn the_projects_metrics_answer_for_the_services_the_person_may_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let mut clickhouse = ClickHouseConfig::new(ch_db.server().base_url.clone());
    clickhouse.database = ch_db.database().to_string();
    clickhouse.username = ch_db.server().username.clone();
    clickhouse.password = ch_db.server().password.clone();
    let (router, store) = platform_over(
        &pool,
        PlatformConfig::default().with_clickhouse(clickhouse),
        Arc::new(LiveDataSourceExecutor::new(
            Some(ch.clone()),
            SsrfPolicy::default(),
        )),
    );

    let project = Uuid::new_v4().to_string();
    let label = Uuid::new_v4().to_string();
    store
        .seed_row(
            "Label",
            json!({ "_id": label, "projectId": project, "name": "Team A", "color": "#000000" }),
        )
        .await?;
    let now = Utc::now();
    let mut services = Vec::new();
    let mut points = String::new();
    for (name, value) in [("Orders", 42), ("Payroll", 777)] {
        let id = Uuid::new_v4().to_string();
        store
            .seed_row(
                "Service",
                json!({ "_id": id, "projectId": project, "name": name }),
            )
            .await?;
        for minutes in [10, 11, 12] {
            let at = now - Duration::minutes(minutes);
            let point = json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project,
                "primaryEntityId": id,
                "primaryEntityType": "OpenTelemetry",
                "name": "http_requests_total",
                "metricPointType": "Gauge",
                "time": format_clickhouse_datetime64(at),
                "timeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
                "attributes": { "service": name },
                "value": value,
                "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "createdAt": format_clickhouse_datetime(now),
            });
            points.push_str(&point.to_string());
            points.push('\n');
        }
        services.push(id);
    }
    ch.insert_json_each_row_bytes("MetricItemV3Local", points.as_bytes())
        .await?;
    let [orders, payroll] = services.as_slice() else {
        return Err("two services".into());
    };
    store
        .seed_row(
            "ServiceLabel",
            json!({ "serviceId": orders, "labelId": label }),
        )
        .await?;

    let owner = Uuid::new_v4().to_string();
    let headers = user_headers(&owner, &project);
    assert_eq!(services_answered(&router, &headers, None).await?, [42, 777]);
    assert_eq!(
        services_answered(&router, &headers, Some(&[payroll])).await?,
        [777]
    );

    // Somebody who reads the metrics of the services with one label reads those, also when
    // they name another service.
    let narrowed = Uuid::new_v4().to_string();
    let headers = member_headers(&narrowed, &project, "ReadTelemetryServiceMetrics");
    let hold = |rows: Vec<UserPermission>| {
        resolver().set_user_tenant_permissions(
            &narrowed,
            &project,
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    };
    hold(vec![UserPermission::allow("ReadTelemetryServiceMetrics")
        .with_scope(PermissionScope::Labels)
        .with_labels([label.clone()])]);
    assert_eq!(services_answered(&router, &headers, None).await?, [42]);
    assert_eq!(
        services_answered(&router, &headers, Some(&[payroll])).await?,
        Vec::<i64>::new()
    );
    assert_eq!(
        services_answered(&router, &headers, Some(&[orders, payroll])).await?,
        [42]
    );
    // And somebody kept from that label reads the others.
    hold(vec![
        UserPermission::allow("ReadTelemetryServiceMetrics"),
        UserPermission::block("ReadTelemetryServiceMetrics").with_labels([label.clone()]),
    ]);
    assert_eq!(services_answered(&router, &headers, None).await?, [777]);

    // A role that reads no metrics.
    for permissions in ["StatusPageAdmin", "ReadDataSource"] {
        let user = Uuid::new_v4().to_string();
        let answer = post(
            &router,
            QUERY,
            &member_headers(&user, &project, permissions),
            &query_of(&json!("oneuptime-metrics")),
        )
        .await?;
        assert_eq!(
            thrown(&answer)?,
            (StatusCode::UNPROCESSABLE_ENTITY, json!(METRICS_REFUSED)),
            "{permissions}"
        );
    }
    Ok(())
}

/// What a PostgreSQL client sends before it trusts the server: it asks for TLS, and the
/// server here presents a certificate nobody signed. Answers the start-up message, which
/// names the user, when the client goes on.
async fn startup_message_of(
    listener: tokio::net::TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
) -> Option<Vec<u8>> {
    let (mut socket, _) = listener.accept().await.ok()?;
    let mut ssl_request = [0_u8; 8];
    socket.read_exact(&mut ssl_request).await.ok()?;
    socket.write_all(b"S").await.ok()?;
    let mut tls = acceptor.accept(socket).await.ok()?;
    let mut message = vec![0_u8; 1024];
    let read = tls.read(&mut message).await.ok()?;
    message.truncate(read);
    (read > 0).then_some(message)
}

#[tokio::test]
async fn a_postgresql_server_is_signed_in_to_once_its_certificate_is_checked() -> TestResult {
    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_string()])?;
    let key = rustls::pki_types::PrivateKeyDer::try_from(certified.signing_key.serialize_der())?;
    let server = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(vec![certified.cert.der().clone()], key)?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));

    for (options, is_signed_in_to) in [
        (json!({ "sslEnabled": true }), false),
        (
            json!({ "sslEnabled": true, "sslRejectUnauthorized": true }),
            false,
        ),
        (
            json!({ "sslEnabled": true, "sslRejectUnauthorized": false }),
            true,
        ),
    ] {
        // Where the executor dials: the first address `localhost` resolves to, which is ::1
        // where the hosts file lists it first (GitHub's runners) and 127.0.0.1 where not.
        let first = tokio::net::lookup_host(("localhost", 0))
            .await?
            .next()
            .ok_or("localhost resolves to no address")?;
        let listener = tokio::net::TcpListener::bind((first.ip(), 0)).await?;
        let port = listener.local_addr()?.port();
        let seen = tokio::spawn(startup_message_of(listener, acceptor.clone()));
        let source = DataSourceRecord {
            id: Uuid::new_v4().to_string(),
            name: "Warehouse".to_string(),
            data_source_type: "PostgreSQL".to_string(),
            database_host: Some("localhost".to_string()),
            database_port: Some(port),
            database_name: Some("warehouse".to_string()),
            username: Some("reporting".to_string()),
            password: Some("a-password".to_string()),
            additional_options: Some(options.clone()),
            ..DataSourceRecord::default()
        };
        let executor = LiveDataSourceExecutor::new(
            None,
            SsrfPolicy {
                allow_private_networks: true,
                allowlist: ["localhost", "127.0.0.1", "::1"]
                    .into_iter()
                    .filter_map(AllowlistEntry::parse)
                    .collect(),
                ..SsrfPolicy::default()
            },
        );
        let answer = tokio::time::timeout(
            StdDuration::from_secs(30),
            executor.test_connection(&source),
        )
        .await?;
        assert!(answer.is_err(), "{options}");
        let seen = tokio::time::timeout(StdDuration::from_secs(30), seen).await??;
        assert_eq!(
            seen.is_some_and(|message| message
                .windows(b"reporting".len())
                .any(|part| part == b"reporting")),
            is_signed_in_to,
            "{options}: {answer:?}"
        );
    }
    Ok(())
}

/// Set in the child: the port of the parent's stand-in PostgreSQL server.
const CHILD_PORT: &str = "OU_DATA_SOURCE_PG_TLS_CHILD_PORT";

/// With the check on, a PostgreSQL data source is dialed at the address the egress guard
/// approved, and its certificate is checked against the data source's host name, as Node's `pg`
/// checked it: one a CA this process trusts (as `NODE_EXTRA_CA_CERTS` adds it) signed for
/// `localhost` is signed in to; one it signed for another host is refused. A process reads
/// `NODE_EXTRA_CA_CERTS` once, so the client is a child process; the server is this one's.
#[tokio::test]
async fn a_postgresql_certificate_is_checked_against_the_host_name_not_the_address() -> TestResult {
    if let Some(port) = std::env::var_os(CHILD_PORT) {
        let port: u16 = port.to_str().ok_or("a port")?.parse()?;
        let source = DataSourceRecord {
            id: Uuid::new_v4().to_string(),
            name: "Warehouse".to_string(),
            data_source_type: "PostgreSQL".to_string(),
            database_host: Some("localhost".to_string()),
            database_port: Some(port),
            database_name: Some("warehouse".to_string()),
            username: Some("reporting".to_string()),
            password: Some("a-password".to_string()),
            additional_options: Some(json!({ "sslEnabled": true, "sslRejectUnauthorized": true })),
            ..DataSourceRecord::default()
        };
        let executor = LiveDataSourceExecutor::new(
            None,
            SsrfPolicy {
                allow_private_networks: true,
                allowlist: ["localhost", "127.0.0.1", "::1"]
                    .into_iter()
                    .filter_map(AllowlistEntry::parse)
                    .collect(),
                ..SsrfPolicy::default()
            },
        );
        let answer = tokio::time::timeout(
            StdDuration::from_secs(30),
            executor.test_connection(&source),
        )
        .await?;
        println!("the data source answered: {answer:?}");
        return Ok(());
    }

    let test =
        "data_source_access::a_postgresql_certificate_is_checked_against_the_host_name_not_the_address";
    let ca = TestCa::new("Data Source Root")?;
    let trusted = ca.pem_file()?;
    for (names, is_signed_in_to) in [(["localhost"], true), (["warehouse.example.com"], false)] {
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(ca.server_config(&names)?));
        // Where the child dials first: the first address `localhost` resolves to.
        let first = tokio::net::lookup_host(("localhost", 0))
            .await?
            .next()
            .ok_or("localhost resolves to no address")?;
        let listener = tokio::net::TcpListener::bind((first.ip(), 0)).await?;
        let port = listener.local_addr()?.port();
        let seen = tokio::spawn(startup_message_of(listener, acceptor));
        let ran = run_again(
            test,
            &[
                (CHILD_PORT, OsString::from(port.to_string())),
                ("NODE_EXTRA_CA_CERTS", OsString::from(trusted.path())),
            ],
            &[],
        )
        .await
        .map_err(|error| error.to_string())?;
        let seen = tokio::time::timeout(StdDuration::from_secs(30), seen).await??;
        assert_eq!(
            seen.is_some_and(|message| message
                .windows(b"reporting".len())
                .any(|part| part == b"reporting")),
            is_signed_in_to,
            "{names:?}: {ran}"
        );
    }
    Ok(())
}
