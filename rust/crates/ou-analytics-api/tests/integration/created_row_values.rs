//! What a create through the API makes of the values of a row: each kind of column takes its own,
//! also written another way, and a refusal names the field and what it takes.

use crate::common::{
    send_json, server_admin_headers, smallest_row, table_at, HeaderCallers, MockClickHouse,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use futures::future::try_join_all;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_schema_ir::ChTableDescriptor;
use ou_telemetry::kept_times::keep_fixed_times;
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn create(
    router: &Router,
    path: &str,
    data: Value,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let body = json!({ "data": data });
    send_json(
        router,
        Method::POST,
        path,
        &server_admin_headers(),
        Some(body),
    )
    .await
}

#[tokio::test]
async fn each_kind_of_column_stores_what_was_sent() -> TestResult {
    keep_fixed_times();
    let (_db, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&[
            "LogItemV3",
            "MetricItemV3",
            "MonitorLogV4",
            "SloHistory",
            "SpanItemV3",
        ])
        .await?
    );
    let state = AnalyticsApiState::new(ch.clone(), Arc::new(HeaderCallers));
    let router = analytics_router(Arc::new(state));
    let longest_name = "é".repeat(512);
    let long_text = "a".repeat(10_000);
    // Rows are stored under no time that is long past.
    let day = Utc::now() - Duration::days(1);
    let in_words = day.format("%a, %d %b %Y 10:00:00 GMT").to_string();
    let day = day.format("%Y-%m-%d").to_string();
    let (midnight, morning) = (format!("{day} 00:00:00"), format!("{day} 10:00:00"));
    let cases = [
        ("/metrics", "name", json!(longest_name), &*longest_name),
        ("/logs", "severityText", json!(longest_name), &longest_name),
        ("/logs", "body", json!(long_text), &long_text),
        ("/logs", "primaryEntityId", json!("web"), "web"),
        (
            "/logs",
            "primaryEntityId",
            json!({ "_type": "ObjectID", "value": "web" }),
            "web",
        ),
        ("/logs", "body", json!("a \"line\""), "a \"line\""),
        ("/logs", "body", json!(1.5), "1.5"),
        ("/logs", "body", json!(true), "true"),
        ("/metrics", "isMonotonic", json!(true), "true"),
        ("/metrics", "isMonotonic", json!(0), "false"),
        ("/metrics", "isMonotonic", json!(" TRUE "), "true"),
        ("/logs", "severityNumber", json!("9"), "9"),
        ("/logs", "severityNumber", json!(9.9), "9"),
        ("/logs", "severityNumber", json!("-1.5e1"), "-15"),
        (
            "/metrics",
            "count",
            json!("9007199254740993"),
            "9007199254740993",
        ),
        ("/metrics", "sum", json!("1e3"), "1000"),
        ("/metrics", "sum", json!(-0.25), "-0.25"),
        (
            "/logs",
            "timeUnixNano",
            json!("18446744073709551615"),
            "18446744073709551615",
        ),
        ("/span", "durationUnixNano", json!(-5.0), "-5"),
        (
            "/span",
            "durationUnixNano",
            json!("170141183460469231731687303715884105727"),
            "170141183460469231731687303715884105727",
        ),
        ("/slo-history", "bucketStart", json!(day), &midnight),
        ("/slo-history", "bucketStart", json!(in_words), &morning),
        (
            "/span",
            "endTime",
            json!("2026-12-16T12:00:00.123456789+02:00"),
            "2026-12-16 10:00:00.123456789",
        ),
        (
            "/span",
            "endTime",
            json!("2026-12-16 12:00+0200"),
            "2026-12-16 10:00:00.000000000",
        ),
        (
            "/span",
            "endTime",
            json!({ "_type": "DateTime", "value": "2026-12-16T10:00:00.000Z" }),
            "2026-12-16 10:00:00.000000000",
        ),
        (
            "/span",
            "endTime",
            json!("1678-01-01"),
            "1678-01-01 00:00:00.000000000",
        ),
        (
            "/span",
            "endTime",
            json!("2261-12-31"),
            "2261-12-31 00:00:00.000000000",
        ),
        (
            "/monitor-log",
            "logBody",
            json!({ "a": [1, null] }),
            r#"{"a":[1,null]}"#,
        ),
        (
            "/monitor-log",
            "logBody",
            json!(r#"{ "a": 1 }"#),
            r#"{"a":1}"#,
        ),
        (
            "/span",
            "events",
            json!([{ "name": "retry" }]),
            r#"[{"name":"retry"}]"#,
        ),
        (
            "/metrics",
            "bucketCounts",
            json!([1, "2", null, 3.9]),
            "[1,2,0,3]",
        ),
        (
            "/metrics",
            "explicitBounds",
            json!([0.5, "1.5", null]),
            "[0.5,1.5,0]",
        ),
        ("/logs", "entityKeys", json!(["a", null]), "['a','']"),
        (
            "/logs",
            "attributes",
            json!({ "a": "b", "c": null }),
            "{'a':'b'}",
        ),
    ];
    let creates = cases
        .iter()
        .enumerate()
        .map(|(row, (path, column, sent, _))| {
            let data = smallest_row(path, json!({ "_id": format!("row-{row}"), *column: sent }));
            create(&router, path, data)
        });
    for ((path, column, sent, _), (status, body)) in cases.iter().zip(try_join_all(creates).await?)
    {
        assert_eq!(status, StatusCode::OK, "{path} {column} {sent}: {body}");
    }
    for (row, (path, column, sent, stored)) in cases.iter().enumerate() {
        let table = table_at(path).ok_or("no table")?.table_name;
        let rows: Vec<Value> = ch
            .query_json_rows(&format!(
                "SELECT toString({column}) AS stored FROM {table} WHERE _id = 'row-{row}'"
            ))
            .await?;
        assert_eq!(
            rows,
            [json!({ "stored": stored })],
            "{path} {column} {sent}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_value_of_another_kind_is_refused_with_the_name_of_its_field() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let whole = "a whole number, or a string of its digits";
    let long = json!("x".repeat(513));
    let short_text = "text of at most 512 characters";
    for (path, column, sent, takes) in [
        // ClickHouse holds these in the memory of each query: its tables, their projections and
        // their summaries are ordered by them.
        ("/logs", "severityText", long.clone(), short_text),
        (
            "/logs",
            "primaryEntityId",
            long.clone(),
            "an ID of at most 512 characters",
        ),
        ("/metrics", "name", long.clone(), short_text),
        ("/metrics", "hostEntityKey", long.clone(), short_text),
        ("/span", "traceId", long.clone(), short_text),
        ("/profile", "profileType", long.clone(), short_text),
        (
            "/profile-sample",
            "stacktraceHash",
            long.clone(),
            short_text,
        ),
        ("/exceptions", "fingerprint", long.clone(), short_text),
        (
            "/kubernetes-cost-allocation",
            "namespace",
            long.clone(),
            short_text,
        ),
        ("/security-events", "className", long.clone(), short_text),
        ("/security-events", "productName", long, short_text),
        ("/logs", "primaryEntityId", json!(["web"]), "an ID"),
        ("/logs", "body", json!({ "a": 1 }), "text"),
        ("/metrics", "isMonotonic", json!("yes"), "true or false"),
        ("/metrics", "isMonotonic", json!(2), "true or false"),
        ("/logs", "severityNumber", json!("high"), "a number"),
        ("/logs", "severityNumber", json!(true), "a number"),
        (
            "/logs",
            "severityNumber",
            json!(3_000_000_000_i64),
            "a number between -2147483648 and 2147483647",
        ),
        (
            "/metrics",
            "count",
            json!(1e19),
            "a number between -9223372036854775808 and 9223372036854775807",
        ),
        ("/metrics", "sum", json!("NaN"), "a number"),
        ("/logs", "timeUnixNano", json!(1.5), whole),
        (
            "/logs",
            "timeUnixNano",
            json!(-1),
            "a number between 0 and 18446744073709551615",
        ),
        ("/span", "durationUnixNano", json!("1.5"), whole),
        ("/logs", "time", json!("nope"), "a date and time"),
        ("/logs", "time", json!(5), "a date and time"),
        (
            "/logs",
            "time",
            json!("2300-01-01"),
            "a date and time between 1678 and 2261",
        ),
        (
            "/slo-history",
            "bucketStart",
            json!("1969-12-31"),
            "a date and time between 1970 and 2105",
        ),
        ("/monitor-log", "logBody", json!("{"), "JSON"),
        (
            "/span",
            "events",
            json!({ "name": "retry" }),
            "a list, as JSON",
        ),
        ("/metrics", "bucketCounts", json!(5), "a list of numbers"),
        (
            "/metrics",
            "explicitBounds",
            json!(["wide"]),
            "a list of numbers",
        ),
        (
            "/logs",
            "attributeKeys",
            json!("a"),
            "a list of text values",
        ),
        (
            "/logs",
            "attributeKeys",
            json!([1]),
            "a list of text values",
        ),
        (
            "/logs",
            "attributes",
            json!("a"),
            "an object whose values are text",
        ),
        (
            "/logs",
            "attributes",
            json!({ "a": 1 }),
            "an object whose values are text",
        ),
    ] {
        let data = smallest_row(path, json!({ column: sent }));
        let (status, body) = create(&router, path, data).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{column} {sent}: {body}");
        let said = format!("Invalid value for {column}. It must be {takes}.");
        assert!(body.contains(&said), "{column} {sent}: {body}");
    }
    let (status, body) = create(
        &router,
        "/logs",
        smallest_row("/logs", json!({ "boddy": "a" })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("Column boddy does not exist"), "{body}");
    assert_eq!(mock.request_count(), 0);
    Ok(())
}

#[tokio::test]
async fn a_row_without_a_required_field_is_refused_with_the_first_one_missing() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    for (path, data, column) in [
        ("/logs", json!({}), "primaryEntityId"),
        // Of the fields missing, the first one of the model.
        ("/logs", json!({ "primaryEntityId": "web" }), "time"),
        ("/change-events", json!({}), "time"),
        (
            "/change-events",
            json!({ "time": null, "title": "v2" }),
            "time",
        ),
        (
            "/change-events",
            json!({ "time": "", "title": "v2" }),
            "time",
        ),
        ("/monitor-log", json!({}), "monitorId"),
        ("/network-flow", json!({}), "networkDeviceId"),
    ] {
        let (status, body) = create(&router, path, data.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {data}: {body}");
        let said = format!("{column} is required");
        assert!(body.contains(&said), "{path} {data}: {body}");
    }
    assert_eq!(mock.request_count(), 0);

    // A column with a default is none that has to be sent.
    let data = json!({ "time": Utc::now().to_rfc3339(), "title": "v2" });
    let (status, body) = create(&router, "/change-events", data).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let created: Value = serde_json::from_str(&body)?;
    assert_eq!(created["eventType"], "deployment", "{body}");
    Ok(())
}

/// Each table takes a row of only the fields that it needs, also when they are false, 0 or empty,
/// and stores the defaults of the others, which the answer shows. It asks for each by its name.
#[tokio::test]
async fn every_table_stores_a_row_of_only_the_fields_it_needs() -> TestResult {
    let tables: Vec<(&str, &ChTableDescriptor)> = ou_schema_ir::ch_tables()
        .iter()
        .filter(|table| !table.create_permissions().is_empty())
        .filter_map(|table| Some((table.crud_api_path?, table)))
        .collect();
    let names: Vec<&str> = tables.iter().map(|(_, table)| table.table_name).collect();
    assert!(names.contains(&"LogItemV3") && names.len() > 9, "{names:?}");
    let (_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&names).await?);
    let state = AnalyticsApiState::new(ch.clone(), Arc::new(HeaderCallers));
    let router = analytics_router(Arc::new(state));
    for (path, table) in tables {
        let mut row = smallest_row(path, json!({}));
        let needed = row.as_object().cloned().unwrap_or_default();
        for field in needed.keys() {
            let mut less = needed.clone();
            less.remove(field);
            let (status, body) = create(&router, path, Value::Object(less)).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {field}: {body}");
            let said = format!("{field} is required");
            assert!(body.contains(&said), "{path}: {body}");
        }
        for (field, value) in &needed {
            match table.find_column(field).map(|column| column.column_type) {
                Some("Text") => row[field] = json!(""),
                Some("Boolean") => row[field] = json!(false),
                _ if value.is_number() => row[field] = json!(0),
                _ => {}
            }
        }
        row["_id"] = json!("smallest");
        let (status, body) = create(&router, path, row).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        let created: Value = serde_json::from_str(&body)?;
        for column in table.columns() {
            let Some(default) = column.documented_default else {
                continue;
            };
            if column.required && column.default_expression.is_none() {
                let default: Value = serde_json::from_str(default)?;
                assert_eq!(created[column.key], default, "{path} {}", column.key);
            }
        }
        let stored: Vec<Value> = ch
            .query_json_rows(&format!(
                "SELECT toString(count()) AS stored FROM {} WHERE _id = 'smallest'",
                table.table_name
            ))
            .await?;
        assert_eq!(stored, [json!({ "stored": "1" })], "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn a_value_that_only_clickhouse_refuses_is_no_error_of_the_server() -> TestResult {
    let mock = MockClickHouse::start(|_| {
        (
            400,
            "Code: 41. DB::Exception: Cannot read DateTime: unexpected word: (while reading the value of key time): (at row 1)\n. (CANNOT_PARSE_DATETIME) (version 26.7.38.18 (official build))"
                .to_string(),
        )
    })
    .await?;
    let router = mock.router()?;
    let row = || smallest_row("/logs", json!({}));
    let (status, body) = create(&router, "/logs", row()).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let said = "Invalid value for time. It must be a date and time.";
    assert!(body.contains(said), "{body}");

    mock.set_responder(|_| {
        (
            400,
            "Code: 27. DB::Exception: Cannot parse input: expected ',' before: '.5}': (at row 1)\n. (CANNOT_PARSE_INPUT_ASSERTION_FAILED) (version 26.7.38.18 (official build))"
                .to_string(),
        )
    });
    let (status, body) = create(&router, "/logs", row()).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let said = "One of the values is not what its field takes.";
    assert!(body.contains(said), "{body}");

    // What the sender cannot mend stays the server's.
    mock.set_responder(|_| {
        (
            500,
            "Code: 243. DB::Exception: Cannot reserve 1.00 MiB, not enough space. (NOT_ENOUGH_SPACE) (version 26.7.38.18 (official build))"
                .to_string(),
        )
    });
    let (status, body) = create(&router, "/logs", row()).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    Ok(())
}

/// ClickHouse keeps the rows of each day of a table by themselves, and takes no more from anyone
/// once there are too many of them.
#[tokio::test]
async fn a_row_of_years_ago_or_of_a_day_to_come_is_refused_by_every_table() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let mut checked = Vec::new();
    for table in ou_schema_ir::ch_tables() {
        let by_time = ou_db_ch::insert_partitions::table_rows_partition(table.table_name);
        let (Some(path), Some(by_time)) = (table.crud_api_path, by_time) else {
            continue;
        };
        let by_server = ["createdAt", "retentionDate"].contains(&by_time.column);
        if table.create_permissions().is_empty() || by_server {
            continue;
        }
        let ago = |days| (Utc::now() - Duration::days(days)).to_rfc3339();
        for (time, is_kept) in [
            ("1971-01-02".to_string(), false),
            (ago(401), false),
            (ago(399), true),
            ("2100-01-01".to_string(), false),
        ] {
            let row = smallest_row(path, json!({ by_time.column: time }));
            let (status, body) = create(&router, path, row).await?;
            if is_kept {
                assert_eq!(status, StatusCode::OK, "{path} {time}: {body}");
                continue;
            }
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {time}: {body}");
            let said = format!(
                "Invalid value for {}. It must be a date and time between 400 days ago and tomorrow.",
                by_time.column
            );
            assert!(body.contains(&said), "{path} {time}: {body}");
        }
        checked.push(table.table_name);
    }
    assert!(
        checked.contains(&"LogItemV3") && checked.len() > 9,
        "{checked:?}"
    );
    Ok(())
}
