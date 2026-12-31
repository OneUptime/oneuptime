//! What a list says of its own length. A page that others follow knows only that there is more; a
//! page past the end counts what there is, so that whoever typed its number is brought to the last
//! page (#22017). The answers are read on a real ClickHouse server (`OU_TEST_CLICKHOUSE_URL`;
//! skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use serde_json::{json, Value};

use crate::common::{
    inlined_statement, ndjson, owner_headers, send_json, telemetry_row, HeaderCallers,
    MockClickHouse, TEST_TENANT_ID,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Rows of each list, and how many of them are of the service `checkout`.
const ROWS: i64 = 25;
const OF_CHECKOUT: i64 = 12;

/// What `path` answers with `query`: its rows, its count and whether more follow.
async fn page(
    router: &Router,
    path: &str,
    (skip, limit): (u64, u64),
    query: &Value,
) -> Result<(usize, u64, bool), Box<dyn std::error::Error>> {
    let (status, answer) = send_json(
        router,
        Method::POST,
        &format!("{path}/get-list?skip={skip}&limit={limit}"),
        &owner_headers(),
        Some(json!({ "query": query, "select": { "_id": true } })),
    )
    .await?;
    if status != StatusCode::OK {
        return Err(format!("{path} at {skip}: {status}: {answer}").into());
    }
    let answer: Value = serde_json::from_str(&answer)?;
    assert_eq!(answer["skip"], json!(skip), "{answer}");
    Ok((
        answer["data"].as_array().ok_or("no rows")?.len(),
        answer["count"].as_u64().ok_or("no count")?,
        answer["hasMore"].as_bool().ok_or("no hasMore")?,
    ))
}

#[tokio::test]
async fn a_page_past_the_end_says_how_many_rows_there_are() -> TestResult {
    let tables = ["LogItemV3", "SpanItemV3", "MetricItemV3"];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let now = Utc::now();
    for table in tables {
        let rows: Vec<Value> = (0..ROWS)
            .map(|n| {
                let name = if n < OF_CHECKOUT {
                    "checkout"
                } else {
                    "search"
                };
                let mut row = telemetry_row(now - Duration::seconds(n), json!({}));
                row["_id"] = json!(format!("row-{n}"));
                row["name"] = json!(name);
                if table == "LogItemV3" {
                    row["body"] = row["name"].take();
                } else if table == "SpanItemV3" {
                    row["startTime"] = row["time"].take();
                } else {
                    // A point without a measurement is none.
                    row["value"] = json!(n);
                }
                row
            })
            .collect();
        clickhouse
            .insert_json_each_row_bytes(table, ndjson(&rows).as_bytes())
            .await?;
    }
    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse,
        Arc::new(HeaderCallers),
    )));

    for (path, name) in [("/logs", "body"), ("/span", "name"), ("/metrics", "name")] {
        let everything = json!({});
        let of_checkout = json!({ name: "checkout" });
        let of_nothing = json!({ name: "nothing" });
        for (asked, query, answer) in [
            // More follow: the count is what was seen, and one more.
            ((0, 10), &everything, (10, 11, true)),
            ((10, 10), &everything, (10, 21, true)),
            // The last page has seen them all.
            ((20, 10), &everything, (5, 25, false)),
            // Past the end: right behind it, and as far as somebody may type.
            ((30, 10), &everything, (0, 25, false)),
            ((25, 5), &everything, (0, 25, false)),
            ((999_999_980, 10), &everything, (0, 25, false)),
            ((9_007_199_254_740_980, 10), &everything, (0, 25, false)),
            // Those that match, not those there are.
            ((990, 10), &of_checkout, (0, 12, false)),
            ((990, 10), &of_nothing, (0, 0, false)),
            ((0, 10), &of_nothing, (0, 0, false)),
        ] {
            let found = page(&router, path, asked, query).await?;
            assert_eq!(found, answer, "{path} {asked:?} {query}");
        }
    }
    Ok(())
}

/// The rows are counted only for whoever is past them, by the same conditions as the list's own.
#[tokio::test]
async fn only_a_page_past_the_end_counts() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let asked = |path: &'static str| {
        let router = router.clone();
        async move {
            let body = json!({ "query": { "severityText": "Error" } });
            send_json(&router, Method::POST, path, &owner_headers(), Some(body)).await
        }
    };
    let statements = || -> Vec<String> {
        let mut requests = mock.requests.lock();
        let statements = requests.iter().map(|raw| inlined_statement(raw)).collect();
        requests.clear();
        statements
    };

    // An empty first page is an empty list, and a CSV has no place for a count.
    for path in [
        "/logs/get-list?skip=0&limit=10",
        "/logs/get-list?skip=30&limit=10&output-type=csv",
    ] {
        let (status, answer) = asked(path).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        assert_eq!(statements().len(), 1, "{path}");
    }

    // Past the end, the rows are counted, whether or not ClickHouse quotes the number.
    mock.set_responder(|request| match request.contains("SELECT count()") {
        true => (200, ndjson(&[json!({ "__count": "7" })])),
        false => (200, String::new()),
    });
    let (status, answer) = asked("/logs/get-list?skip=30&limit=10").await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let answer: Value = serde_json::from_str(&answer)?;
    assert_eq!(answer["count"], json!(7));
    assert_eq!(answer["hasMore"], json!(false));
    let statements_sent = statements();
    let [list, count] = statements_sent.as_slice() else {
        return Err(format!("{statements_sent:?}").into());
    };
    let conditions = |statement: &str| -> Option<String> {
        let (_, after) = statement.split_once(" WHERE ")?;
        let end = [" ORDER BY ", " SETTINGS ", " LIMIT "]
            .iter()
            .filter_map(|word| after.find(word))
            .min()
            .unwrap_or(after.len());
        after.get(..end).map(|text| text.trim().to_string())
    };
    assert!(conditions(list).is_some_and(|text| text.contains("Error")));
    assert_eq!(conditions(count), conditions(list), "{list}\n{count}");

    // A row on the page is proof enough of what comes before it.
    mock.set_responder(|_| (200, ndjson(&[json!({ "_id": "a" })])));
    let (_, answer) = asked("/logs/get-list?skip=30&limit=10").await?;
    let answer: Value = serde_json::from_str(&answer)?;
    assert_eq!(answer["count"], json!(31));
    assert_eq!(statements().len(), 1);
    // So is one that a page of no rows leaves out.
    let (_, answer) = asked("/logs/get-list?skip=30&limit=0").await?;
    let answer: Value = serde_json::from_str(&answer)?;
    assert_eq!(answer["hasMore"], json!(true));
    assert_eq!(statements().len(), 1);
    Ok(())
}

/// Somebody who may read no record that matches has no pages, whichever they ask for: the answer
/// used to count the rows it had been told to skip.
#[tokio::test]
async fn a_page_of_nothing_one_may_read_counts_nothing() -> TestResult {
    let mock =
        MockClickHouse::start(|_| (200, ndjson(&[json!({ "resourceType": "Monitor" })]))).await?;
    let auditor = [
        ("tenantid", TEST_TENANT_ID),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ReadAuditLog"),
    ];
    let (status, answer) = send_json(
        &mock.router()?,
        Method::POST,
        "/audit-log/get-list?skip=40&limit=10",
        &auditor,
        Some(json!({ "query": { "resourceName": "Prod API" } })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let answer: Value = serde_json::from_str(&answer)?;
    assert_eq!(answer["data"], json!([]));
    assert_eq!(answer["count"], json!(0));
    Ok(())
}
