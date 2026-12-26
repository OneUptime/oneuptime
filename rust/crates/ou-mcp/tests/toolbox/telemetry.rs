//! The tools that read traces and logs: what they find, of whom, and in whose words.

use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};

use crate::harness::{
    ch_time, insert, iso, lines, mcp, metric_point, seed, TestResult, BILLING, CHECKOUT, DASHBOARD,
    MEMBER_TOKEN, PAYMENTS, PROJECT_A, PROJECT_B,
};

const TRACE: &str = "0af7651916cd43dd8448eb211c80319c";

/// A span of `service`, which started `at` and took `ms`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn span(
    project: &str,
    service: &str,
    trace: &str,
    id: &str,
    parent: &str,
    name: &str,
    at: DateTime<Utc>,
    ms: i64,
    failed: bool,
) -> Value {
    let start = at.timestamp_nanos_opt().unwrap_or_default();
    let end = at + Duration::milliseconds(ms);
    json!({
        "_id": format!("{trace}-{id}"),
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "OpenTelemetry",
        "traceId": trace,
        "spanId": id,
        "parentSpanId": parent,
        "name": name,
        "kind": "SPAN_KIND_SERVER",
        "startTime": ch_time(at),
        "endTime": ch_time(end),
        "startTimeUnixNano": start,
        "endTimeUnixNano": start + ms * 1_000_000,
        "durationUnixNano": ms * 1_000_000,
        "statusCode": if failed { 2 } else { 1 },
        "isRootSpan": parent.is_empty(),
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": ch_time(at),
    })
}

/// A log line of `service`, written `at`.
pub(crate) fn log(
    project: &str,
    service: &str,
    id: &str,
    at: DateTime<Utc>,
    severity: &str,
    body: &str,
    attributes: Value,
) -> Value {
    json!({
        "_id": id,
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "OpenTelemetry",
        "time": ch_time(at),
        "timeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
        "severityText": severity,
        "severityNumber": if severity == "ERROR" { 17 } else { 9 },
        "body": body,
        "traceId": if severity == "ERROR" { TRACE } else { "" },
        "attributes": attributes,
        "attributeKeys": attributes.as_object().map(|a| a.keys().cloned().collect::<Vec<_>>()),
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": ch_time(at),
    })
}

#[tokio::test]
async fn a_trace_is_its_spans_as_a_tree_of_the_callers_own_project() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let at = Utc::now() - Duration::hours(2);
    let after = |ms: i64| at + Duration::milliseconds(ms);
    insert(
        &client,
        "SpanItemV3",
        &[
            span(
                PROJECT_A,
                CHECKOUT,
                TRACE,
                "a1",
                "",
                "GET /checkout",
                at,
                250,
                false,
            ),
            span(
                PROJECT_A,
                PAYMENTS,
                TRACE,
                "b1",
                "a1",
                "charge card",
                after(10),
                200,
                true,
            ),
            span(
                PROJECT_A,
                PAYMENTS,
                TRACE,
                "c1",
                "b1",
                "POST /pay",
                after(20),
                180,
                true,
            ),
            span(
                PROJECT_A,
                CHECKOUT,
                TRACE,
                "d1",
                "a1",
                "render ana@example.com",
                after(220),
                25,
                false,
            ),
            // Another project's span of the same trace id, and another trace of project A's.
            span(
                PROJECT_B,
                BILLING,
                TRACE,
                "e1",
                "",
                "GET /billing",
                at,
                5,
                false,
            ),
            span(
                PROJECT_A,
                CHECKOUT,
                &"f".repeat(32),
                "f1",
                "",
                "GET /health",
                at,
                1,
                false,
            ),
        ],
    )
    .await?;
    let mcp = mcp(&pool, client, "")?;

    let answer = mcp
        .read(&mcp.keys.member_a, "get_trace", json!({ "traceId": TRACE }))
        .await?;
    assert_eq!(
        answer,
        json!({
            "success": true,
            "tool": "get_trace",
            "rowCount": 4,
            "isTruncated": false,
            "redactionCount": 1,
            "data": "- GET /checkout (250ms)\n  - charge card (200ms) [ERROR]\n    - POST /pay (180ms) [ERROR]\n  - render [redacted-email] (25ms)",
            "citation": {
                "label": format!("Trace {TRACE} (4 spans)"),
                "url": format!("{DASHBOARD}/{PROJECT_A}/traces/view/{TRACE}"),
                "target": { "type": "TraceView", "params": { "traceId": TRACE } },
            },
        })
    );
    // A signed-in client reads the same, as its person.
    let signed_in = mcp
        .call_signed_in(MEMBER_TOKEN, "get_trace", json!({ "traceId": TRACE }))
        .await?
        .map_err(|failure| failure.message)?;
    assert_eq!(signed_in["data"], answer["data"]);
    // Another project's caller reads that project's spans of it alone.
    let theirs = mcp
        .read(&mcp.keys.member_b, "get_trace", json!({ "traceId": TRACE }))
        .await?;
    assert_eq!(lines(&theirs), ["GET /billing (5ms)"]);
    // A caller limited to the storefront label reads its service's spans: the payments service's
    // are not shown, nor counted.
    let labelled = mcp
        .read(
            &mcp.keys.storefront_a,
            "get_trace",
            json!({ "traceId": TRACE }),
        )
        .await?;
    assert_eq!(labelled["rowCount"], json!(2), "{labelled}");
    assert!(!labelled["data"]
        .as_str()
        .ok_or("data")?
        .contains("charge card"));
    // A trace there is none of.
    let none = mcp
        .read(
            &mcp.keys.member_a,
            "get_trace",
            json!({ "traceId": "0".repeat(32) }),
        )
        .await?;
    assert_eq!(none["rowCount"], json!(0));
    assert_eq!(none["data"], json!("(no data found)"));
    // Without one, nothing is read.
    assert_eq!(
        mcp.refusal(&mcp.keys.member_a, "get_trace", json!({}))
            .await?,
        (400, "traceId is required.".to_owned())
    );

    // The same spans, by operation: the slowest first, each with its latencies.
    let window = json!({ "startTime": iso(at - Duration::hours(1)), "endTime": iso(at + Duration::hours(1)) });
    let with = |more: Value| {
        let mut arguments = window.as_object().cloned().unwrap_or_default();
        arguments.extend(more.as_object().cloned().unwrap_or_default());
        Value::Object(arguments)
    };
    let by_name = mcp
        .read(&mcp.keys.member_a, "query_traces", with(json!({})))
        .await?;
    assert_eq!(by_name["rowCount"], json!(5), "{by_name}");
    assert!(
        lines(&by_name).contains(
            &"name=charge card | count=1 | errorCount=1 | avgMs=200 | p50Ms=200 | p90Ms=200 | p95Ms=200 | p99Ms=200 | minMs=200 | maxMs=200".to_owned()
        ),
        "{by_name}"
    );
    let names: Vec<String> = lines(&by_name)
        .iter()
        .filter_map(|line| line.split(" | ").next())
        .map(|name| name.replace("name=", ""))
        .collect();
    assert_eq!(
        names,
        [
            "GET /checkout",
            "charge card",
            "POST /pay",
            "render [redacted-email]",
            "GET /health"
        ]
    );
    assert_eq!(
        by_name["citation"]["label"],
        json!(format!(
            "Trace analytics by name (p95Duration), {} \u{2013} {}",
            iso(at - Duration::hours(1)),
            iso(at + Duration::hours(1))
        ))
    );
    // The first service is the one with the most of what is asked.
    for (metric, first) in [
        (
            "errorCount",
            format!("primaryEntityId={PAYMENTS} | count=2 | errorCount=2"),
        ),
        (
            "count",
            format!("primaryEntityId={CHECKOUT} | count=3 | errorCount=0"),
        ),
        (
            "maxDuration",
            format!("primaryEntityId={CHECKOUT} | count=3 | errorCount=0"),
        ),
        (
            "minDuration",
            format!("primaryEntityId={PAYMENTS} | count=2 | errorCount=2"),
        ),
    ] {
        let by_service = mcp
            .read(
                &mcp.keys.member_a,
                "query_traces",
                with(json!({ "groupBy": "primaryEntityId", "metric": metric, "limit": 1 })),
            )
            .await?;
        assert_eq!(by_service["rowCount"], json!(1));
        assert!(
            lines(&by_service)[0].starts_with(&first),
            "{metric}: {by_service}"
        );
    }
    // One service's, or the spans a filter takes.
    for (filter, wanted) in [
        (json!({ "serviceId": PAYMENTS }), 2),
        (json!({ "serviceId": BILLING }), 0),
        (json!({ "nameSearchText": "CHECKOUT" }), 1),
        (json!({ "rootOnly": true }), 2),
    ] {
        let found = mcp
            .read(&mcp.keys.member_a, "query_traces", with(filter.clone()))
            .await?;
        assert_eq!(found["rowCount"], json!(wanted), "{filter}: {found}");
    }
    // The label holds here too, named or not.
    let labelled = mcp
        .read(&mcp.keys.storefront_a, "query_traces", with(json!({})))
        .await?;
    assert_eq!(labelled["rowCount"], json!(3), "{labelled}");
    let not_theirs = mcp
        .read(
            &mcp.keys.storefront_a,
            "query_traces",
            with(json!({ "serviceId": PAYMENTS })),
        )
        .await?;
    assert_eq!(not_theirs["rowCount"], json!(0), "{not_theirs}");
    for (arguments, wanted) in [
        (json!({ "metric": "p42" }), "Invalid metric: p42"),
        (json!({ "groupBy": "host" }), "Invalid groupBy: host"),
        (
            json!({ "startTime": "yesterday" }),
            "startTime \"yesterday\" is not a valid ISO 8601 timestamp (e.g. 2024-01-31T13:00:00Z).",
        ),
    ] {
        assert_eq!(
            mcp.refusal(&mcp.keys.member_a, "query_traces", arguments)
                .await?,
            (400, wanted.to_owned())
        );
    }
    Ok(())
}

#[tokio::test]
async fn logs_are_searched_and_counted_over_time_as_far_as_the_caller_reads() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    // On the hour, so that the buckets hold what the test put in each.
    let hour = DateTime::<Utc>::from_timestamp((Utc::now().timestamp() / 3600 - 3) * 3600, 0)
        .ok_or("hour")?;
    let at = |minutes: i64| hour + Duration::minutes(minutes);
    insert(
        &client,
        "LogItemV3",
        &[
            log(
                PROJECT_A,
                CHECKOUT,
                "l1",
                at(5),
                "INFO",
                "cart opened",
                json!({ "cart": "a1" }),
            ),
            log(
                PROJECT_A,
                CHECKOUT,
                "l2",
                at(65),
                "ERROR",
                "checkout failed for ana@example.com",
                json!({ "cart": "a1", "http.status_code": "500" }),
            ),
            log(
                PROJECT_A,
                PAYMENTS,
                "l3",
                at(66),
                "ERROR",
                "card declined",
                json!({ "cart": "b2" }),
            ),
            log(
                PROJECT_A,
                PAYMENTS,
                "l4",
                at(67),
                "INFO",
                "retrying",
                json!({}),
            ),
            log(
                PROJECT_B,
                BILLING,
                "l5",
                at(68),
                "ERROR",
                "another project's error",
                json!({}),
            ),
        ],
    )
    .await?;
    let mcp = mcp(&pool, client, "")?;
    let window = |more: Value| {
        let mut arguments =
            json!({ "startTime": iso(hour), "endTime": iso(hour + Duration::hours(2)) });
        if let (Some(arguments), Some(more)) = (arguments.as_object_mut(), more.as_object()) {
            arguments.extend(more.clone());
        }
        arguments
    };

    // The newest first, with what to follow them to.
    let found = mcp
        .read(
            &mcp.keys.member_a,
            "search_logs",
            window(json!({ "severityTexts": ["ERROR"] })),
        )
        .await?;
    assert_eq!(
        lines(&found),
        [
            format!("time={} | severity=ERROR | body=card declined | traceId={TRACE}", iso(at(66))),
            format!("time={} | severity=ERROR | body=checkout failed for [redacted-email] | traceId={TRACE}", iso(at(65))),
        ],
        "{found}"
    );
    assert_eq!(found["redactionCount"], json!(1));
    assert_eq!(
        found["citation"],
        json!({
            "label": format!("Logs {} \u{2013} {} (2 shown)", iso(hour), iso(hour + Duration::hours(2))),
            "url": format!("{DASHBOARD}/{PROJECT_A}/logs"),
            "target": { "type": "Logs" },
        })
    );
    for (filter, wanted) in [
        (json!({}), 4),
        (json!({ "limit": 1 }), 1),
        (json!({ "bodySearchText": "DECLINED" }), 1),
        (json!({ "traceId": TRACE }), 2),
        (json!({ "serviceId": CHECKOUT }), 2),
        (json!({ "serviceId": BILLING }), 0),
        (json!({ "attributes": { "cart": "a1" } }), 2),
        (
            json!({ "attributes": { "cart": "a1", "http.status_code": 500 } }),
            1,
        ),
    ] {
        let found = mcp
            .read(&mcp.keys.member_a, "search_logs", window(filter.clone()))
            .await?;
        assert_eq!(found["rowCount"], json!(wanted), "{filter}: {found}");
    }
    assert_eq!(
        mcp.refusal(
            &mcp.keys.member_a,
            "search_logs",
            json!({ "attributes": "cart=a1" })
        )
        .await?,
        (
            400,
            "attributes must be an object of attribute keys and values, e.g. {\"state\": \"idle\"}."
                .to_owned()
        )
    );
    // The last hour, when the call names none: these are older.
    let last_hour = mcp
        .read(&mcp.keys.member_a, "search_logs", json!({}))
        .await?;
    assert_eq!(last_hour["data"], json!("(no rows found)"));

    // Counted over time, the two hours cut in 48: a row for each moment with a log, a column for
    // each severity.
    let counted = mcp
        .read(&mcp.keys.member_a, "log_histogram", window(json!({})))
        .await?;
    assert_eq!(
        lines(&counted),
        [
            format!("time={} | INFO=1", iso(at(3))),
            format!("time={} | ERROR=1", iso(at(63))),
            format!("time={} | ERROR=1 | INFO=1", iso(at(66))),
        ]
    );
    assert_eq!(
        counted["citation"]["label"],
        json!(format!(
            "Log volume by severity, {} \u{2013} {}",
            iso(hour),
            iso(hour + Duration::hours(2))
        ))
    );

    // A caller limited to the storefront label: the payments service's logs are neither found
    // nor counted, asked for or not.
    let labelled = mcp
        .read(
            &mcp.keys.storefront_a,
            "search_logs",
            window(json!({ "severityTexts": ["ERROR"] })),
        )
        .await?;
    assert_eq!(labelled["rowCount"], json!(1), "{labelled}");
    let counted = mcp
        .read(&mcp.keys.storefront_a, "log_histogram", window(json!({})))
        .await?;
    assert_eq!(
        lines(&counted),
        [
            format!("time={} | INFO=1", iso(at(3))),
            format!("time={} | ERROR=1", iso(at(63))),
        ]
    );
    let not_theirs = mcp
        .read(
            &mcp.keys.storefront_a,
            "log_histogram",
            window(json!({ "serviceId": PAYMENTS })),
        )
        .await?;
    assert_eq!(not_theirs["rowCount"], json!(0), "{not_theirs}");
    Ok(())
}

#[tokio::test]
async fn a_metric_is_read_as_one_number_or_one_series_for_each_attribute_value() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let start = DateTime::<Utc>::from_timestamp((Utc::now().timestamp() / 3600 - 2) * 3600, 0)
        .ok_or("start")?;
    let at = |minutes: i64| start + Duration::minutes(minutes);
    insert(
        &client,
        "MetricItemV3",
        &[
            metric_point(
                PROJECT_A,
                CHECKOUT,
                "cart.size",
                at(1),
                2.0,
                json!({ "region": "eu" }),
            ),
            metric_point(
                PROJECT_A,
                CHECKOUT,
                "cart.size",
                at(1),
                4.0,
                json!({ "region": "us" }),
            ),
            metric_point(
                PROJECT_A,
                PAYMENTS,
                "cart.size",
                at(2),
                9.0,
                json!({ "region": "us" }),
            ),
            metric_point(
                PROJECT_B,
                BILLING,
                "cart.size",
                at(1),
                100.0,
                json!({ "region": "eu" }),
            ),
            metric_point(
                PROJECT_A,
                CHECKOUT,
                "system.cpu.utilization",
                at(1),
                0.25,
                json!({ "state": "user" }),
            ),
            metric_point(
                PROJECT_A,
                CHECKOUT,
                "system.cpu.utilization",
                at(2),
                0.5,
                json!({ "state": "user" }),
            ),
            metric_point(
                PROJECT_A,
                CHECKOUT,
                "system.cpu.utilization",
                at(1),
                0.75,
                json!({ "state": "idle" }),
            ),
        ],
    )
    .await?;
    let mcp = mcp(&pool, client, "")?;
    let window = |more: Value| {
        let mut arguments =
            json!({ "startTime": iso(start), "endTime": iso(start + Duration::minutes(30)) });
        if let (Some(arguments), Some(more)) = (arguments.as_object_mut(), more.as_object()) {
            arguments.extend(more.clone());
        }
        arguments
    };

    // A number for each minute, the newest first, the caller's own project's alone.
    let read = mcp
        .read(
            &mcp.keys.member_a,
            "query_metrics",
            window(json!({ "metricName": "cart.size" })),
        )
        .await?;
    assert_eq!(
        lines(&read),
        [
            format!("timestamp={} | value=9", iso(at(2))),
            format!("timestamp={} | value=3", iso(at(1))),
        ],
        "{read}"
    );
    assert_eq!(
        read["citation"]["label"],
        json!(format!(
            "Avg(cart.size), {} \u{2013} {}",
            iso(start),
            iso(start + Duration::minutes(30))
        ))
    );
    for (filter, wanted) in [
        (json!({ "aggregationType": "Sum" }), "value=6"),
        (json!({ "attributes": { "region": "eu" } }), "value=2"),
        (json!({ "entityId": PAYMENTS }), "value=9"),
    ] {
        let mut arguments = filter.clone();
        arguments["metricName"] = json!("cart.size");
        let read = mcp
            .read(&mcp.keys.member_a, "query_metrics", window(arguments))
            .await?;
        let rows = lines(&read);
        let oldest = rows.last().ok_or("a row")?;
        assert!(oldest.ends_with(wanted), "{filter}: {read}");
    }

    // One series for each value of an attribute, the highest peak first.
    let by_region = mcp
        .read(
            &mcp.keys.member_a,
            "query_metrics",
            window(json!({ "metricName": "cart.size", "groupBy": ["region"], "aggregationType": "Max" })),
        )
        .await?;
    let rows = lines(&by_region);
    assert!(
        rows[0].starts_with("series=region=us | min=4 | avg=6.5 | max=9 | latest=9 | trend="),
        "{by_region}"
    );
    assert!(rows[1].starts_with("series=region=eu | "), "{by_region}");
    assert!(
        rows[2].starts_with("2 series by region, the highest peak first. Each trend lists one value per 1-minute bucket from"),
        "{by_region}"
    );
    assert_eq!(by_region["rowCount"], json!(2));

    // A host's CPU is split by its state, though the call asked for one number, and says why.
    let cpu = mcp
        .read(
            &mcp.keys.member_a,
            "query_metrics",
            window(json!({ "metricName": "system.cpu.utilization" })),
        )
        .await?;
    assert_eq!(cpu["rowCount"], json!(2), "{cpu}");
    let text = cpu["data"].as_str().ok_or("data")?;
    assert!(text.contains("series=state=idle"), "{cpu}");
    assert!(
        text.contains("system.cpu.utilization is reported once per state, so it was read one series per state:"),
        "{cpu}"
    );
    assert!(cpu["citation"]["label"]
        .as_str()
        .is_some_and(|label| label.starts_with("Avg(system.cpu.utilization) by state, ")));

    // A caller limited to the storefront label never reads the payments service's points.
    let labelled = mcp
        .read(
            &mcp.keys.storefront_a,
            "query_metrics",
            window(json!({ "metricName": "cart.size", "aggregationType": "Max" })),
        )
        .await?;
    assert_eq!(
        lines(&labelled),
        [format!("timestamp={} | value=4", iso(at(1)))],
        "{labelled}"
    );
    for (arguments, wanted) in [
        (
            json!({}),
            "metricName is required. Use lookup_context with type 'metricNames' to discover metric names.",
        ),
        (
            json!({ "metricName": "cart.size", "aggregationType": "Median" }),
            "Invalid aggregationType: Median",
        ),
        (
            json!({ "metricName": "cart.size", "groupBy": ["a", "b", "c", "d"] }),
            "groupBy takes at most 3 attribute keys; 4 were given.",
        ),
    ] {
        assert_eq!(
            mcp.refusal(&mcp.keys.member_a, "query_metrics", arguments)
                .await?,
            (400, wanted.to_owned())
        );
    }

    // What there is to ask for: the services, the metrics and the attributes of the project.
    sqlx::query(
        r#"INSERT INTO "MetricType" (_id, version, "projectId", name) VALUES (gen_random_uuid(), 1, $1, 'cart.size'), (gen_random_uuid(), 1, $1, 'system.cpu.utilization'), (gen_random_uuid(), 1, $2, 'invoices')"#,
    )
    .bind(uuid::Uuid::parse_str(PROJECT_A)?)
    .bind(uuid::Uuid::parse_str(PROJECT_B)?)
    .execute(&pool)
    .await?;
    let lookup = |arguments: Value| mcp.read(&mcp.keys.member_a, "lookup_context", arguments);
    let services = lookup(json!({ "type": "services" })).await?;
    assert_eq!(
        lines(&services),
        [
            format!("id={CHECKOUT} | name=checkout"),
            format!("id={PAYMENTS} | name=payments"),
        ],
        "{services}"
    );
    assert_eq!(
        services["citation"],
        json!({ "label": "Telemetry services (2 found)" })
    );
    let found = lookup(json!({ "type": "services", "nameSearch": "PAY" })).await?;
    assert_eq!(lines(&found), [format!("id={PAYMENTS} | name=payments")]);
    let metrics = lookup(json!({ "type": "metricNames" })).await?;
    assert_eq!(
        lines(&metrics),
        ["name=cart.size", "name=system.cpu.utilization"],
        "{metrics}"
    );
    let keys = lookup(json!({
        "type": "attributeKeys", "telemetryType": "Metric", "metricName": "cart.size"
    }))
    .await?;
    assert_eq!(lines(&keys), ["region"], "{keys}");
    assert_eq!(
        keys["citation"]["label"],
        json!("cart.size Metric attribute keys (1 found)")
    );
    let none = lookup(json!({ "type": "attributeKeys", "nameSearch": "region" })).await?;
    assert_eq!(none["data"], json!("(no data found)"), "{none}");
    assert_eq!(
        mcp.refusal(
            &mcp.keys.member_a,
            "lookup_context",
            json!({ "type": "people" })
        )
        .await?,
        (
            400,
            "Invalid lookup type: people. Use one of: services, metricNames, attributeKeys."
                .to_owned()
        )
    );
    // The attributes of what a team blocks: the block is named.
    assert_eq!(
        mcp.refusal(
            &mcp.keys.blocked_from_logs_a,
            "lookup_context",
            json!({ "type": "attributeKeys", "telemetryType": "Log" })
        )
        .await?,
        (
            403,
            "You are not authorized to read Log because Read Logs is in your team's permission block list."
                .to_owned()
        )
    );
    Ok(())
}

#[tokio::test]
async fn the_top_exceptions_are_the_open_ones_seen_most_with_where_they_happened() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let now = Utc::now();
    let stack = "TypeError: total is undefined\n    at total (/srv/app/src/cart.js:42:7)\n    at run (/srv/app/node_modules/express/router.js:9:1)";
    for (project, service, message, count, last_seen, is_resolved, trace) in [
        (
            PROJECT_A,
            CHECKOUT,
            "total is undefined for ana@example.com",
            12,
            now,
            false,
            Some(stack),
        ),
        (
            PROJECT_A,
            PAYMENTS,
            "card declined",
            40,
            now - Duration::hours(3),
            false,
            None,
        ),
        (PROJECT_A, CHECKOUT, "fixed already", 99, now, true, None),
        (
            PROJECT_A,
            CHECKOUT,
            "long ago",
            70,
            now - Duration::days(20),
            false,
            None,
        ),
        (
            PROJECT_B,
            BILLING,
            "another project's",
            500,
            now,
            false,
            None,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryException" (_id, version, "projectId", "primaryEntityId", message, "exceptionType", fingerprint, "occuranceCount", "firstSeenAt", "lastSeenAt", "isResolved", "isArchived", "stackTrace")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, 'TypeError', md5($3), $4, $5, $6, $7, false, $8)"#,
        )
        .bind(uuid::Uuid::parse_str(project)?)
        .bind(uuid::Uuid::parse_str(service)?)
        .bind(message)
        .bind(count)
        .bind(last_seen - Duration::days(1))
        .bind(last_seen)
        .bind(is_resolved)
        .bind(trace)
        .execute(&pool)
        .await?;
    }
    let mcp = mcp(&pool, client, "")?;

    let top = mcp
        .read(&mcp.keys.member_a, "top_exceptions", json!({}))
        .await?;
    let rows = lines(&top);
    assert_eq!(rows.len(), 2, "{top}");
    assert!(
        rows[0].contains("type=TypeError | message=card declined | occurrences=40"),
        "{top}"
    );
    assert!(
        rows[1].contains("message=total is undefined for [redacted-email] | occurrences=12"),
        "{top}"
    );
    assert!(
        rows[1].ends_with("topFrame=/srv/app/src/cart.js:42:7 (total)"),
        "{top}"
    );
    assert_eq!(
        top["citation"]["label"],
        json!("Top exceptions, last 168h (2 found)")
    );
    assert_eq!(
        top["citation"]["url"],
        json!(format!("{DASHBOARD}/{PROJECT_A}/exceptions/unresolved"))
    );
    for (arguments, wanted) in [
        (json!({ "includeResolved": true }), 3),
        (json!({ "lastSeenWithinHours": 720 }), 3),
        (json!({ "lastSeenWithinHours": 1 }), 1),
        // Out of bounds, it is held to them: a month, and at least one.
        (json!({ "lastSeenWithinHours": 5000 }), 3),
        (json!({ "limit": 0 }), 1),
        (json!({ "includeResolved": "yes" }), 2),
        (json!({ "serviceId": PAYMENTS }), 1),
        (json!({ "serviceId": BILLING }), 0),
    ] {
        let top = mcp
            .read(&mcp.keys.member_a, "top_exceptions", arguments.clone())
            .await?;
        assert_eq!(top["rowCount"], json!(wanted), "{arguments}: {top}");
    }
    // A page says which rows it holds, of how many.
    for (skip, message, said) in [
        (
            0,
            "card declined",
            "Showing rows 1\u{2013}1 of 2 total. Pass skip to page further.",
        ),
        (
            1,
            "total is undefined",
            "Showing rows 2\u{2013}2 of 2 total. Pass skip to page further.",
        ),
        (
            2,
            "(no rows found)",
            "No rows at skip=2; there are 2 total. Lower skip to page back.",
        ),
    ] {
        let page = mcp
            .read(
                &mcp.keys.member_a,
                "top_exceptions",
                json!({ "limit": 1, "skip": skip }),
            )
            .await?;
        let told = lines(&page);
        assert_eq!(told[0], said, "{page}");
        assert!(told[1].contains(message), "{page}");
        assert_eq!(
            page["citation"]["label"],
            json!("Top exceptions, last 168h (2 found)")
        );
    }
    // A caller limited to the storefront label reads its service's exceptions alone.
    let labelled = mcp
        .read(&mcp.keys.storefront_a, "top_exceptions", json!({}))
        .await?;
    assert_eq!(labelled["rowCount"], json!(1), "{labelled}");
    assert!(
        !labelled["data"].as_str().ok_or("data")?.contains("card"),
        "{labelled}"
    );
    Ok(())
}
