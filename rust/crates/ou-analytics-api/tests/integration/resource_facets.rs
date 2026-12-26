//! The services, hosts and clusters the sidebars of the explorers list: every one the caller may
//! read, found by name, with the rows each has in the window (#16950). On a real Postgres and a
//! real ClickHouse server; skipped without them unless `OU_TEST_REQUIRE_SERVICES=1`.

use crate::common::{
    ndjson, owner_headers, send_json, telemetry_row, HeaderCallers, MockClickHouse, TEST_TENANT_ID,
    TIMED_OUT,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use serde_json::{json, Value};
use sqlx::PgPool;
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
    for (_, table) in EXPLORERS {
        let mut rows = Vec::new();
        for (minute, (resource, kind)) in [
            (WEB, "OpenTelemetry"),
            (WEB, "OpenTelemetry"),
            (WEB, "Service"),
            (PAYMENT, "OpenTelemetry"),
            (DATABASE_HOST, "Host"),
            (DATABASE_HOST, "Host"),
        ]
        .into_iter()
        .enumerate()
        {
            let at = opened()? + Duration::minutes(i64::try_from(minute)?);
            let mut row = telemetry_row(
                at,
                json!({ "primaryEntityId": resource, "primaryEntityType": kind }),
            );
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
            rows.push(row);
        }
        clickhouse
            .insert_json_each_row_bytes(table, ndjson(&rows).as_bytes())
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

    // The resources of every kind are one column: one statement counts them all, and the severity
    // of a log or the status of a span with them.
    for (path, column) in [
        (EXPLORERS[0].0, "severityText"),
        (EXPLORERS[1].0, "statusCode"),
    ] {
        let before = mock.request_count();
        let asked = [column, "primaryEntityId", "hostId", "kubernetesClusterId"];
        sidebar(&router, path, &[], json!({ "facetKeys": asked })).await?;
        assert_eq!(mock.request_count() - before, 1, "{path}");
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
