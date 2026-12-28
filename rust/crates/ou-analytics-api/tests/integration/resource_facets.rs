//! The services, hosts and clusters the sidebars of the explorers list: every one the caller may
//! read, found by name, with the rows each has in the window (#16950). On a real Postgres and a
//! real ClickHouse server; skipped without them unless `OU_TEST_REQUIRE_SERVICES=1`.

use crate::common::{
    inlined_statement, ndjson, owner_headers, send_json, telemetry_row, HeaderCallers,
    MockClickHouse, TEST_TENANT_ID, TIMED_OUT,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{
    compute_entity_key, key_for_host, key_for_k8s_cluster, ClickHouseClient, ClickHouseConfig,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OTHER_PROJECT: &str = "44444444-4444-4444-4444-444444444444";
const WEB: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const PAYMENT: &str = "aaaaaaaa-0000-4000-8000-000000000002";
const CART: &str = "aaaaaaaa-0000-4000-8000-000000000003";
const DATABASE_HOST: &str = "bbbbbbbb-0000-4000-8000-000000000001";
const QUIET_HOST: &str = "bbbbbbbb-0000-4000-8000-000000000002";
const CLUSTER: &str = "cccccccc-0000-4000-8000-000000000001";
const ENVIRONMENT: &str = "dddddddd-0000-4000-8000-000000000001";
const DOCKER_HOST: &str = "eeeeeeee-0000-4000-8000-000000000001";
const FUNCTION: &str = "eeeeeeee-0000-4000-8000-000000000002";
const DATABASE: &str = "eeeeeeee-0000-4000-8000-000000000003";

const EXPLORERS: [(&str, &str); 4] = [
    ("/telemetry/logs/facets", "LogItemV3"),
    ("/telemetry/traces/facets", "SpanItemV3"),
    ("/telemetry/exceptions/facets", "ExceptionItemV3"),
    ("/telemetry/metrics/facets", "MetricItemV3"),
];

fn opened() -> Result<DateTime<Utc>, chrono::ParseError> {
    "2026-05-14T10:00:00Z".parse()
}

/// Two projects' resources: `web`, `payment` and `cart`, two hosts, a cluster and a cloud
/// environment in one, and another `payment` in the other.
async fn store_resources(pool: &PgPool) -> TestResult {
    for (id, slug) in [(TEST_TENANT_ID, "shop"), (OTHER_PROJECT, "other")] {
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1::uuid, 1, $2, $2)"#,
        )
        .bind(id)
        .bind(slug)
        .execute(pool)
        .await?;
    }
    for (id, project, name, deleted) in [
        (WEB, TEST_TENANT_ID, "web", false),
        (PAYMENT, TEST_TENANT_ID, "Payment API", false),
        (CART, TEST_TENANT_ID, "cart_100%", false),
        (
            "aaaaaaaa-0000-4000-8000-000000000004",
            TEST_TENANT_ID,
            "payment-retired",
            true,
        ),
        (
            "aaaaaaaa-0000-4000-8000-000000000005",
            OTHER_PROJECT,
            "payment-elsewhere",
            false,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Service" (_id, version, "projectId", name, slug, "deletedAt")
               VALUES ($1::uuid, 1, $2::uuid, $3, $1, CASE WHEN $4 THEN now() END)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(deleted)
        .execute(pool)
        .await?;
    }
    for (table, identifier, id, name, identified) in [
        (
            "Host",
            "hostIdentifier",
            DATABASE_HOST,
            "database-1",
            "ip-10-0-0-5",
        ),
        (
            "Host",
            "hostIdentifier",
            QUIET_HOST,
            "backup",
            "ip-10-0-0-6",
        ),
        (
            "KubernetesCluster",
            "clusterIdentifier",
            CLUSTER,
            "Production EU",
            "eks-eu-west-1",
        ),
        (
            "CloudResource",
            "resourceIdentifier",
            ENVIRONMENT,
            "aws-main",
            "env-1",
        ),
        // Discovered from cloud monitoring: no row of telemetry belongs to it.
        (
            "CloudResource",
            "resourceIdentifier",
            "dddddddd-0000-4000-8000-000000000002",
            "aws-queue",
            "arn:queue",
        ),
    ] {
        let statement = format!(
            r#"INSERT INTO "{table}" (_id, version, "projectId", name, slug, "{identifier}")
               VALUES ($1::uuid, 1, $2::uuid, $3, $1, $4)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .bind(id)
            .bind(TEST_TENANT_ID)
            .bind(name)
            .bind(identified)
            .execute(pool)
            .await?;
    }
    sqlx::query(
        r#"UPDATE "CloudResource" SET "cloudResourceKind" = 'resource' WHERE name = 'aws-queue'"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Rows of each explorer's table: three of `web`, one of `payment` and two of a host.
async fn store_rows(clickhouse: &ClickHouseClient) -> TestResult {
    let of = |resource, kind| json!({ "primaryEntityId": resource, "primaryEntityType": kind });
    store_minutely(
        clickhouse,
        &[
            of(WEB, "OpenTelemetry"),
            of(WEB, "OpenTelemetry"),
            of(WEB, "Service"),
            of(PAYMENT, "OpenTelemetry"),
            of(DATABASE_HOST, "Host"),
            of(DATABASE_HOST, "Host"),
        ],
    )
    .await
}

/// A row in each explorer's table with the columns of each of `rows`, a minute apart.
async fn store_minutely(clickhouse: &ClickHouseClient, rows: &[Value]) -> TestResult {
    for (_, table) in EXPLORERS {
        let mut stored = Vec::new();
        for (minute, columns) in rows.iter().enumerate() {
            let at = opened()? + Duration::minutes(i64::try_from(minute)?);
            let mut row = telemetry_row(at, columns.clone());
            let time = row["time"].clone();
            let more = match table {
                "SpanItemV3" => json!({ "name": "GET /", "startTime": time, "endTime": time }),
                "MetricItemV3" => json!({ "name": "requests", "value": 1.0 }),
                "ExceptionItemV3" => json!({ "message": "disk is full", "fingerprint": "f" }),
                _ => json!({ "body": "disk is full" }),
            };
            if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
                row.extend(more.clone());
            }
            stored.push(row);
        }
        clickhouse
            .insert_json_each_row_bytes(table, ndjson(&stored).as_bytes())
            .await?;
    }
    Ok(())
}

fn router(clickhouse: ClickHouseClient, pool: PgPool) -> Router {
    analytics_router(Arc::new(
        AnalyticsApiState::new(clickhouse, Arc::new(HeaderCallers)).with_pg_pool(pool),
    ))
}

/// The values a sidebar lists, each as `name count id`, and the facets that ran out of time.
async fn sidebar(
    router: &Router,
    path: &str,
    more: &[(&str, &str)],
    asked: Value,
) -> Result<(Value, Value), Box<dyn std::error::Error>> {
    let mut body = json!({
        "startTime": "2026-05-14T09:59:00Z",
        "endTime": "2026-05-14T11:00:00Z",
    });
    if let (Some(body), Some(asked)) = (body.as_object_mut(), asked.as_object()) {
        body.extend(asked.clone());
    }
    let headers = [&owner_headers()[..], more].concat();
    let (status, answer) = send_json(router, Method::POST, path, &headers, Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{path} {asked}: {answer}");
    let mut answer: Value = serde_json::from_str(&answer)?;
    let mut facets = json!({});
    for (key, values) in answer["facets"].as_object().into_iter().flatten() {
        let lines: Vec<String> = values
            .as_array()
            .into_iter()
            .flatten()
            .map(|value| {
                format!(
                    "{} {} {}",
                    value["displayName"].as_str().unwrap_or("(no name)"),
                    value["count"],
                    value["value"].as_str().unwrap_or("(no id)")
                )
            })
            .collect();
        facets[key] = json!(lines);
    }
    Ok((facets, answer["timedOutFacets"].take()))
}

fn line(name: &str, count: u64, id: &str) -> String {
    format!("{name} {count} {id}")
}

#[tokio::test]
async fn the_sidebars_find_resources_by_name_and_list_the_quiet_ones() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = EXPLORERS.map(|(_, table)| table);
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    store_resources(&pool).await?;
    store_rows(&clickhouse).await?;
    let router = router(clickhouse, pool);

    for (path, _) in EXPLORERS {
        // With the most rows first, and one that sent nothing too.
        let (facets, timed_out) = sidebar(
            &router,
            path,
            &[],
            json!({ "facetKeys": ["primaryEntityId", "hostId", "kubernetesClusterId",
                "cloudResourceId", "dockerHostId", "hostId"] }),
        )
        .await?;
        assert_eq!(
            facets,
            json!({
                "primaryEntityId": [
                    line("web", 3, WEB), line("Payment API", 1, PAYMENT), line("cart_100%", 0, CART),
                ],
                "hostId": [line("database-1", 2, DATABASE_HOST), line("backup", 0, QUIET_HOST)],
                "kubernetesClusterId": [line("Production EU", 0, CLUSTER)],
                "cloudResourceId": [line("aws-main", 0, ENVIRONMENT)],
                "dockerHostId": [],
            }),
            "{path}"
        );
        assert_eq!(timed_out, json!([]), "{path}");

        // Part of the name, in any case, with spaces around it. A % and a _ are themselves.
        for (key, search, found) in [
            (
                "primaryEntityId",
                "pay",
                vec![line("Payment API", 1, PAYMENT)],
            ),
            (
                "serviceId",
                "PAYMENT",
                vec![line("Payment API", 1, PAYMENT)],
            ),
            (
                "primaryEntityId",
                "  cart  ",
                vec![line("cart_100%", 0, CART)],
            ),
            ("primaryEntityId", "0%", vec![line("cart_100%", 0, CART)]),
            ("primaryEntityId", "t_1", vec![line("cart_100%", 0, CART)]),
            ("primaryEntityId", "w_b", vec![]),
            ("primaryEntityId", "nothing", vec![]),
            (
                "hostId",
                "DATABASE",
                vec![line("database-1", 2, DATABASE_HOST)],
            ),
            // By what telemetry calls it, too.
            ("hostId", "10-0-0-6", vec![line("backup", 0, QUIET_HOST)]),
            (
                "kubernetesClusterId",
                "production",
                vec![line("Production EU", 0, CLUSTER)],
            ),
            (
                "kubernetesClusterId",
                "eks-eu",
                vec![line("Production EU", 0, CLUSTER)],
            ),
        ] {
            let (facets, _) = sidebar(
                &router,
                path,
                &[],
                json!({ "facetKeys": [key], "facetSearchText": { key: search } }),
            )
            .await?;
            assert_eq!(facets[key], json!(found), "{path} {key} {search:?}");
        }

        // A window without rows still lists every service.
        let (facets, _) = sidebar(
            &router,
            path,
            &[],
            json!({ "facetKeys": ["primaryEntityId"], "startTime": "2026-05-13T10:00:00Z",
                "endTime": "2026-05-13T11:00:00Z" }),
        )
        .await?;
        assert_eq!(
            facets["primaryEntityId"],
            json!([
                line("cart_100%", 0, CART),
                line("Payment API", 0, PAYMENT),
                line("web", 0, WEB),
            ]),
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_sidebar_lists_only_what_its_caller_may_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = EXPLORERS.map(|(_, table)| table);
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    store_resources(&pool).await?;
    store_rows(&clickhouse).await?;
    let router = router(clickhouse, pool);

    let keys = json!({ "facetKeys": ["primaryEntityId", "hostId", "kubernetesClusterId"] });
    let some = format!("{PAYMENT},{QUIET_HOST}");
    for (path, _) in EXPLORERS {
        for (header, ids, listed) in [
            (
                "x-ou-readable-ids",
                some.as_str(),
                json!({
                    "primaryEntityId": [line("Payment API", 1, PAYMENT)],
                    "hostId": [line("backup", 0, QUIET_HOST)],
                    "kubernetesClusterId": [],
                }),
            ),
            (
                "x-ou-blocked-ids",
                some.as_str(),
                json!({
                    "primaryEntityId": [line("web", 3, WEB), line("cart_100%", 0, CART)],
                    "hostId": [line("database-1", 2, DATABASE_HOST)],
                    "kubernetesClusterId": [line("Production EU", 0, CLUSTER)],
                }),
            ),
            (
                "x-ou-readable-ids",
                "",
                json!({ "primaryEntityId": [], "hostId": [], "kubernetesClusterId": [] }),
            ),
        ] {
            let (facets, _) = sidebar(&router, path, &[(header, ids)], keys.clone()).await?;
            assert_eq!(facets, listed, "{path} {header} {ids}");
        }
    }
    Ok(())
}

/// A Docker host that is the host `database-1` too, a function and a database.
async fn store_more_resources(pool: &PgPool) -> TestResult {
    let p = TEST_TENANT_ID;
    for statement in [
        format!(
            r#"INSERT INTO "DockerHost" (_id, version, "projectId", name, slug, "hostIdentifier")
               VALUES ('{DOCKER_HOST}', 1, '{p}', 'containers', 'containers', 'ip-10-0-0-5')"#
        ),
        format!(
            r#"INSERT INTO "ServerlessFunction"
               (_id, version, "projectId", name, slug, "functionIdentifier")
               VALUES ('{FUNCTION}', 1, '{p}', 'Thumbnails', 'thumbnails', 'thumbnails')"#
        ),
        format!(
            r#"INSERT INTO "DatabaseServer"
               (_id, version, "projectId", name, slug, "databaseIdentifier", "dbSystem")
               VALUES ('{DATABASE}', 1, '{p}', 'Orders', 'orders', 'orders', 'postgresql')"#
        ),
        format!(
            r#"INSERT INTO "DatabaseServerEndpoint"
               (_id, version, "projectId", "databaseServerId", endpoint, "isPrimary")
               VALUES (gen_random_uuid(), 1, '{p}', '{DATABASE}', 'orders.internal:5432', true),
                      (gen_random_uuid(), 1, '{p}', '{DATABASE}', 'replica.internal:5432', false)"#
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// What services sent from a cluster, a host and a function, and what a host sent itself.
fn rows_that_name_resources() -> Vec<Value> {
    let host = key_for_host(TEST_TENANT_ID, "ip-10-0-0-5");
    let cluster = key_for_k8s_cluster(TEST_TENANT_ID, "eks-eu-west-1");
    let endpoint = |address| {
        let known_by = BTreeMap::from([("server.address", address), ("server.port", "5432")]);
        compute_entity_key(TEST_TENANT_ID, "database.server", &known_by)
    };
    let on_host = |service, name| {
        json!({
            "primaryEntityId": service, "entityKeys": [host], "hostEntityKey": host,
            "attributes": { "resource.host.name": name },
        })
    };
    let in_cluster = |service, node| {
        json!({
            "primaryEntityId": service, "entityKeys": [cluster], "k8sClusterEntityKey": cluster,
            "attributes": {
                "resource.k8s.cluster.name": "eks-eu-west-1", "resource.host.name": node,
            },
        })
    };
    vec![
        in_cluster(WEB, "some-pod"),
        // A node of the cluster that is a host of the project too.
        in_cluster(PAYMENT, "ip-10-0-0-6"),
        on_host(WEB, "ip-10-0-0-5"),
        // The name in other letters is the same host by its key.
        on_host(WEB, "IP-10-0-0-5"),
        // The host's own row says twice whose it is.
        on_host(DATABASE_HOST, "ip-10-0-0-5"),
        // From before rows had entity keys.
        json!({ "primaryEntityId": WEB, "attributes": { "resource.host.name": "ip-10-0-0-5" } }),
        // A call that both of the database's addresses are named in.
        json!({
            "primaryEntityId": WEB,
            "entityKeys": [endpoint("orders.internal"), endpoint("replica.internal")],
        }),
        json!({ "primaryEntityId": PAYMENT, "attributes": { "resource.faas.name": "thumbnails" } }),
        json!({ "primaryEntityId": CART }),
    ]
}

/// How many rows the bars of a chart count together.
fn drawn(answer: &str) -> Result<u64, Box<dyn std::error::Error>> {
    let answer: Value = serde_json::from_str(answer)?;
    let bars = answer["buckets"].as_array().ok_or("no bars")?;
    let count = |bar: &Value| {
        bar["count"]
            .as_u64()
            .or_else(|| bar["count"].as_str()?.parse().ok())
    };
    Ok(bars.iter().filter_map(count).sum())
}

/// A service runs on a host and in a cluster: its rows are filed under the service, and name
/// these beside it.
#[tokio::test]
async fn the_number_beside_a_resource_is_how_many_rows_a_click_on_it_lists() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = EXPLORERS.map(|(_, table)| table);
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    store_resources(&pool).await?;
    store_more_resources(&pool).await?;
    store_minutely(&clickhouse, &rows_that_name_resources()).await?;
    let router = router(clickhouse, pool);

    let hosts_and_clusters = json!({
        "hostId": [line("database-1", 4, DATABASE_HOST), line("backup", 1, QUIET_HOST)],
        "dockerHostId": [line("containers", 4, DOCKER_HOST)],
        "kubernetesClusterId": [line("Production EU", 2, CLUSTER)],
    });
    let hosts = json!({ "hostId": hosts_and_clusters["hostId"] });
    let mut all = hosts_and_clusters.clone();
    all["serverlessFunctionId"] = json!([line("Thumbnails", 1, FUNCTION)]);
    all["databaseServerId"] = json!([line("Orders", 1, DATABASE)]);
    // The services keep the numbers of what is filed under them.
    all["primaryEntityId"] = json!([
        line("web", 5, WEB),
        line("Payment API", 2, PAYMENT),
        line("cart_100%", 1, CART),
    ]);
    for (path, chart, list) in [
        (
            "/telemetry/logs/facets",
            "/telemetry/logs/histogram",
            Some("/logs/get-list"),
        ),
        (
            "/telemetry/traces/facets",
            "/telemetry/traces/histogram",
            Some("/span/get-list"),
        ),
        (
            "/telemetry/exceptions/facets",
            "/telemetry/exceptions/histogram",
            None,
        ),
    ] {
        for expected in [&hosts, &hosts_and_clusters, &all] {
            let facets = expected.as_object().ok_or("no facets")?;
            let keys: Vec<&String> = facets.keys().collect();
            let (listed, timed_out) =
                sidebar(&router, path, &[], json!({ "facetKeys": keys })).await?;
            assert_eq!(&listed, expected, "{path}");
            assert_eq!(timed_out, json!([]), "{path}");
        }

        for (kind, resource, count) in [
            ("hostId", DATABASE_HOST, 4),
            ("hostId", QUIET_HOST, 1),
            ("dockerHostId", DOCKER_HOST, 4),
            ("kubernetesClusterId", CLUSTER, 2),
            ("serverlessFunctionId", FUNCTION, 1),
            ("databaseServerId", DATABASE, 1),
        ] {
            let chosen = json!({ "resourceFilters": { kind: [resource] } });
            let mut asked = chosen.clone();
            asked["startTime"] = json!("2026-05-14T09:59:00Z");
            asked["endTime"] = json!("2026-05-14T11:00:00Z");
            let headers = owner_headers();
            let (status, bars) =
                send_json(&router, Method::POST, chart, &headers, Some(asked)).await?;
            assert_eq!(status, StatusCode::OK, "{chart}: {bars}");
            assert_eq!(drawn(&bars)?, count, "{chart} {kind}: {bars}");

            let Some(list) = list else { continue };
            let asked = json!({ "query": chosen, "select": { "_id": true } });
            let (status, rows) =
                send_json(&router, Method::POST, list, &headers, Some(asked)).await?;
            assert_eq!(status, StatusCode::OK, "{list}: {rows}");
            let rows: Value = serde_json::from_str(&rows)?;
            let rows = rows["data"].as_array().ok_or("no rows")?;
            assert_eq!(u64::try_from(rows.len())?, count, "{list} {kind}");
        }
    }
    Ok(())
}

/// Counting the rows that name a resource reads each of them. Where there are too many, the
/// services and the severities are counted all the same.
#[tokio::test]
async fn a_range_too_large_to_count_resources_in_still_lists_them() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    store_resources(&pool).await?;
    let mock = MockClickHouse::start(|raw| {
        // The other reads of spans may read ten times as many rows.
        let statement = inlined_statement(raw);
        let limit = statement.split("max_rows_to_read = ").nth(1).unwrap_or("");
        let limit: String = limit.chars().take_while(char::is_ascii_digit).collect();
        if limit == "50000000" {
            let refused = "Code: 158. DB::Exception: Limit for rows. (TOO_MANY_ROWS)";
            return (500, refused.to_string());
        }
        let web = json!({ "facet": 0, "value": WEB, "count": "7" });
        (200, ndjson(&[web]))
    })
    .await?;
    let client = ClickHouseClient::new(ClickHouseConfig::new(mock.url.clone()))?;
    let router = router(client, pool);

    let refused = "This query would read more than 50 million rows, more than one query may read. \
                   Try a shorter time range or more specific filters.";
    let hosts = json!([
        { "displayName": "backup", "value": QUIET_HOST, "count": 0 },
        { "displayName": "database-1", "value": DATABASE_HOST, "count": 0 },
    ]);
    for path in ["/telemetry/logs/facets", "/telemetry/traces/facets"] {
        let asked = json!({ "facetKeys": ["primaryEntityId", "hostId"] });
        let headers = owner_headers();
        let (status, answer) =
            send_json(&router, Method::POST, path, &headers, Some(asked)).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        let answer: Value = serde_json::from_str(&answer)?;
        let services = answer["facets"]["primaryEntityId"].as_array();
        let first = services.and_then(|services| services.first());
        assert_eq!(
            first,
            Some(&json!({ "displayName": "web", "value": WEB, "count": 7 })),
            "{path}"
        );
        assert_eq!(answer["facets"]["hostId"], hosts, "{path}");
        assert_eq!(answer["failedFacets"], json!({ "hostId": refused }));

        // A facet that is asked for alone, as one with a value chosen is.
        let asked = json!({ "facetKeys": ["hostId"] });
        let (status, answer) =
            send_json(&router, Method::POST, path, &headers, Some(asked)).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        let answer: Value = serde_json::from_str(&answer)?;
        assert_eq!(answer["facets"]["hostId"], hosts, "{path}");
        assert_eq!(answer["failedFacets"], json!({ "hostId": refused }));
    }
    Ok(())
}

/// Most projects have few of the kinds a sidebar asks for.
#[tokio::test]
async fn only_the_kinds_a_project_has_are_counted() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    store_resources(&pool).await?;
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let client = ClickHouseClient::new(ClickHouseConfig::new(mock.url.clone()))?;
    let router = router(client, pool);

    for (path, _) in EXPLORERS {
        let before = mock.request_count();
        let (facets, _) = sidebar(
            &router,
            path,
            &[],
            json!({ "facetKeys": ["hostId", "dockerHostId", "podmanHostId", "cephClusterId",
                "kubernetesClusterId", "rumApplicationId"],
                "facetSearchText": { "kubernetesClusterId": "no such cluster" } }),
        )
        .await?;
        assert_eq!(mock.request_count() - before, 1, "{path}");
        assert_eq!(
            facets["hostId"],
            json!([
                line("backup", 0, QUIET_HOST),
                line("database-1", 0, DATABASE_HOST),
            ]),
            "{path}"
        );
        assert_eq!(facets["dockerHostId"], json!([]), "{path}");
        assert_eq!(facets["kubernetesClusterId"], json!([]), "{path}");
    }

    // One statement counts the services, and the severity of a log or the status of a span with
    // them, and one the resources of every other kind.
    for (path, column) in [
        (EXPLORERS[0].0, "severityText"),
        (EXPLORERS[1].0, "statusCode"),
    ] {
        let before = mock.request_count();
        let asked = [column, "primaryEntityId", "hostId", "kubernetesClusterId"];
        sidebar(&router, path, &[], json!({ "facetKeys": asked })).await?;
        assert_eq!(mock.request_count() - before, 2, "{path}");
    }

    // A count that takes too long says so, and keeps the list.
    mock.set_responder(|_| (504, TIMED_OUT.to_string()));
    let (facets, timed_out) = sidebar(
        &router,
        "/telemetry/logs/facets",
        &[],
        json!({ "facetKeys": ["kubernetesClusterId"] }),
    )
    .await?;
    assert_eq!(
        (facets, timed_out),
        (
            json!({ "kubernetesClusterId": [line("Production EU", 0, CLUSTER)] }),
            json!(["kubernetesClusterId"]),
        )
    );
    Ok(())
}
