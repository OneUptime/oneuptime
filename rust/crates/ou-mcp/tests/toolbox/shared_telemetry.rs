//! The telemetry as OneUptime AI reads it on the server itself ([`SharedToolReads`]): of the time
//! that was asked, to its end, and no more of it than whoever reads may see.

use std::sync::Arc;

use async_trait::async_trait;
use axum::http::request::Parts;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::caller::CallerResolver;
use ou_analytics_api::hashed_address::scrub_hash_token_of_ip;
use ou_analytics_api::in_process::AnalyticsReads;
use ou_analytics_api::scope::CallerContext;
use ou_analytics_api::{AnalyticsApiError, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{InteractionProps, ReadAudience, UserPermission};
use ou_mcp::SharedToolReads;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::changes::change;
use crate::harness::{
    insert, insert_row, iso, metric_point, record, TestResult, BILLING, CHECKOUT, PAYMENTS,
    PROJECT_A, PROJECT_B, STOREFRONT_LABEL, USER,
};
use crate::profiles::{profile, sample};
use crate::shared_reads::{member, person, AnyResult, Server};
use crate::telemetry::{log, span};

/// The hour that began `hours` ago, on the clock.
fn hours_ago(hours: i64) -> AnyResult<DateTime<Utc>> {
    let hour = Utc::now().timestamp() / 3600 - hours;
    Ok(DateTime::from_timestamp(hour * 3600, 0).ok_or("an hour")?)
}

/// The window an answer says it covers, in its first line.
pub(crate) fn window_of(told: &str) -> AnyResult<(DateTime<Utc>, DateTime<Utc>)> {
    let times: Vec<DateTime<Utc>> = told
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|word| DateTime::parse_from_rfc3339(word).ok())
        .map(|time| time.to_utc())
        .collect();
    match times[..] {
        [start, end] => Ok((start, end)),
        _ => Err(format!("no window is named: {told}").into()),
    }
}

/// What the field `name` of each row of an answer says, in the answer's order.
pub(crate) fn fields<'a>(told: &'a str, name: &str) -> Vec<&'a str> {
    let name = format!("{name}=");
    told.lines()
        .filter_map(|line| line.strip_prefix("- "))
        .filter_map(|line| {
            line.split(" | ")
                .find_map(|field| field.strip_prefix(&name))
        })
        .collect()
}

/// `arguments` over the window from `start` to `end`.
fn over(start: DateTime<Utc>, end: DateTime<Utc>, mut arguments: Value) -> Value {
    arguments["startTime"] = json!(iso(start));
    arguments["endTime"] = json!(iso(end));
    arguments
}

/// Stores the data points `rows` selects as `kind`s of the checkout service: each `seconds`
/// after `start`, with its `attributes` and the columns `more` names.
async fn store(
    client: &ClickHouseClient,
    (metric, kind): (&str, &str),
    start: DateTime<Utc>,
    more: &str,
    rows: &str,
) -> TestResult {
    client
        .execute(&format!(
            "INSERT INTO MetricItemV3 (_id, projectId, primaryEntityId, primaryEntityType, \
             retentionDate, createdAt, name, metricPointType, time, timeUnixNano, attributes, \
             attributeKeys, {more}) \
             SELECT toString(generateUUIDv4()), '{PROJECT_A}', '{CHECKOUT}', 'OpenTelemetry', \
             toDateTime('2099-01-01 00:00:00'), now(), '{metric}', '{kind}', \
             toDateTime64({}, 9, 'UTC') + seconds AS at, toUnixTimestamp64Nano(at), attributes, \
             mapKeys(attributes), {more} FROM ({rows})",
            start.timestamp()
        ))
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_time_is_read_as_it_is_written_and_every_answer_says_which() -> TestResult {
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    let (_ch, client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let today = Utc::now().date_naive();
    let yesterday = today - Duration::days(1);
    let midnight = yesterday
        .and_hms_opt(0, 0, 0)
        .ok_or("the day begins")?
        .and_utc();
    let at = |hours: i64, minutes: i64| midnight + Duration::minutes(hours * 60 + minutes);
    let line = |id: &str, at, body: &str| log(PROJECT_A, CHECKOUT, id, at, "INFO", body, json!({}));
    insert(
        &client,
        "LogItemV3",
        &[
            line("l1", at(9, 30), "before ten"),
            line("l2", at(10, 30), "after ten"),
            line("l3", at(23, 59), "late"),
        ],
    )
    .await?;
    server.clickhouse = Some(client);

    // Without a zone, without seconds, a date alone; an end alone counts its hour back.
    for (arguments, wanted, window) in [
        (
            json!({ "startTime": format!("{yesterday}T10:00"), "endTime": format!("{yesterday}T11:00") }),
            vec!["after ten"],
            (at(10, 0), at(11, 0)),
        ),
        (
            json!({ "startTime": yesterday.to_string(), "endTime": today.to_string() }),
            vec!["late", "after ten", "before ten"],
            (at(0, 0), at(24, 0)),
        ),
        (
            json!({ "endTime": format!("{yesterday}T10:00:00Z") }),
            vec!["before ten"],
            (at(9, 0), at(10, 0)),
        ),
        (
            json!({ "endTime": format!("{yesterday}T12:00:00+02:00") }),
            vec!["before ten"],
            (at(9, 0), at(10, 0)),
        ),
        // No more than thirty days before the end.
        (
            json!({
                "startTime": (yesterday - Duration::days(90)).to_string(),
                "endTime": format!("{yesterday}T11:00"),
            }),
            vec!["after ten", "before ten"],
            (at(11, 0) - Duration::days(30), at(11, 0)),
        ),
    ] {
        let told = server
            .told(&member(), "search_logs", arguments.clone())
            .await?;
        assert_eq!(fields(&told, "body"), wanted, "{arguments}: {told}");
        assert_eq!(window_of(&told)?, window, "{arguments}: {told}");
    }

    let owner = person(vec![UserPermission::allow("ProjectOwner")]);
    for (tool, arguments, hours) in [
        ("search_logs", json!({}), 1),
        ("log_histogram", json!({}), 24),
        ("query_metrics", json!({ "metricName": "cart.size" }), 24),
        ("query_traces", json!({}), 24),
        ("get_profile_hotspots", json!({}), 1),
        (
            "get_profile_function",
            json!({ "functionName": "total" }),
            1,
        ),
        ("search_security_events", json!({}), 24),
        ("security_event_summary", json!({}), 24),
        ("recent_changes", json!({}), 24),
    ] {
        // Without a time: up to now.
        let told = server.told(&owner, tool, arguments.clone()).await?;
        let (start, end) = window_of(&told)?;
        assert_eq!(end - start, Duration::hours(hours), "{tool}: {told}");
        assert!(Utc::now() - end < Duration::minutes(5), "{tool}: {told}");
        // What is no time, or none that can be, is refused: another one is never read for it.
        for (start, end, wanted) in [
            (
                "yesterday at ten",
                "",
                "startTime \"yesterday at ten\" is not a valid ISO 8601 timestamp (e.g. 2024-01-31T13:00:00Z).",
            ),
            (
                "",
                "ten o'clock",
                "endTime \"ten o'clock\" is not a valid ISO 8601 timestamp (e.g. 2024-01-31T14:00:00Z).",
            ),
            (
                "2026-12-24T11:00",
                "2026-12-24T10:00",
                "startTime must be before endTime.",
            ),
        ] {
            let mut arguments = arguments.clone();
            for (key, time) in [("startTime", start), ("endTime", end)] {
                if !time.is_empty() {
                    arguments[key] = json!(time);
                }
            }
            let refused = server.answer(&owner, tool, arguments).await?;
            assert_eq!(refused.err().as_deref(), Some(wanted), "{tool}");
        }
    }
    Ok(())
}

/// The numbers of what was observed, over the whole window, however many points it has: 28,800
/// here, of which the last half hour is slow.
#[tokio::test]
async fn a_busy_metric_is_told_to_the_end_of_its_window() -> TestResult {
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    let (_ch, client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let start = hours_ago(24)?;
    let end = start + Duration::hours(24);
    let histogram = "count, sum, min, max, value, bucketCounts, explicitBounds";
    store(
        &client,
        ("http.server.request.duration", "Histogram"),
        start,
        histogram,
        "SELECT number * 3 AS seconds, map('http.route', '/pay') AS attributes, \
         number >= 28200 AS is_slow, 10 AS count, if(is_slow, 9000, 100) AS sum, \
         sum / 10 AS min, sum / 10 AS max, sum AS value, \
         if(is_slow, [0, 10], [10, 0]) AS bucketCounts, [100.] AS explicitBounds \
         FROM numbers(28800)",
    )
    .await?;
    // Twelve routes, each slower than the one before and asked less often: the slowest is not
    // among the ten that are counted most.
    store(
        &client,
        ("http.client.request.duration", "Histogram"),
        start,
        histogram,
        "SELECT number AS seconds, map('http.route', concat('/r', toString(number))) AS attributes, \
         (12 - number) * 1000 AS count, count * (number + 0.5) AS sum, number AS min, \
         number + 1 AS max, sum AS value, \
         arrayMap(i -> if(i = number + 1, count, 0), range(1, 14)) AS bucketCounts, \
         arrayMap(i -> toFloat64(i), range(1, 13)) AS explicitBounds FROM numbers(12)",
    )
    .await?;
    server.clickhouse = Some(client);

    for (aggregation, usual, slow) in [("Avg", 10, 900), ("P95", 50, 150)] {
        let arguments = json!({
            "metricName": "http.server.request.duration", "aggregationType": aggregation,
        });
        let told = server
            .told(&member(), "query_metrics", over(start, end, arguments))
            .await?;
        assert!(
            told.starts_with(&format!(
                "{aggregation}(http.server.request.duration), {} \u{2013} {}\n",
                iso(start),
                iso(end)
            )),
            "{told}"
        );
        // Every quarter of an hour, the newest first.
        let rows: Vec<&str> = told.lines().skip(1).collect();
        assert_eq!(rows.len(), 96, "{told}");
        for (row, quarter) in rows.iter().zip((0..96).rev()) {
            let value = if quarter >= 94 { slow } else { usual };
            let at = iso(start + Duration::minutes(quarter * 15));
            assert_eq!(*row, format!("- timestamp={at} | value={value}"));
        }
    }

    let arguments = json!({
        "metricName": "http.client.request.duration", "aggregationType": "P95",
        "groupBy": ["http.route"],
    });
    let window = over(start, start + Duration::minutes(10), arguments);
    let told = server.told(&member(), "query_metrics", window).await?;
    let routes: Vec<String> = (2..12)
        .rev()
        .map(|route| format!("http.route=/r{route}"))
        .collect();
    assert_eq!(fields(&told, "series"), routes, "{told}");
    let slowest: Vec<String> = (2..12).rev().map(|route| format!("{route}.5")).collect();
    assert_eq!(fields(&told, "max"), slowest, "{told}");
    Ok(())
}

#[tokio::test]
async fn whoever_may_not_read_a_kind_of_telemetry_is_told_why_its_attributes_are_not() -> TestResult
{
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    let (_ch, client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    server.clickhouse = Some(client);
    let keys_of = |kind: &str| json!({ "type": "attributeKeys", "telemetryType": kind });
    let kept_from_logs = person(vec![
        UserPermission::allow("ProjectMember"),
        UserPermission {
            team_name: Some("Contractors".to_owned()),
            ..UserPermission::block("ReadTelemetryServiceLog")
        },
    ]);
    for (props, kind, why) in [
        (
            &kept_from_logs,
            "Log",
            "You are not authorized to read Log because Read Logs is in the \"Contractors\" team's permission block list.",
        ),
        (
            &member(),
            "SecurityEvent",
            "to give you one of these permissions: Project Owner, Project Admin, Security Admin, Security Member, Security Viewer, Read Security Event.",
        ),
    ] {
        let refused = server.answer(props, "lookup_context", keys_of(kind)).await??;
        assert!(!refused.success, "{refused:?}");
        assert!(
            refused
                .text
                .starts_with("Refused: lookup_context was not allowed for the current user. ")
                && refused.text.contains(why),
            "{}",
            refused.text
        );
    }
    // The other kinds are looked up.
    for kind in ["Metric", "Trace"] {
        server
            .told(&kept_from_logs, "lookup_context", keys_of(kind))
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_metric_in_parts_keeps_its_end_and_what_sums_its_series_up() -> TestResult {
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    let (_ch, client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let start = hours_ago(24)?;
    let end = start + Duration::hours(24);
    // A day of a host's CPU, which is busy in the last half hour alone.
    store(
        &client,
        ("system.cpu.utilization", "Gauge"),
        start,
        "value",
        "SELECT intDiv(number, 8) * 60 AS seconds, \
         ['user', 'system', 'nice', 'idle', 'wait', 'interrupt', 'softirq', 'steal'][number % 8 + 1] AS state, \
         map('state', state) AS attributes, seconds >= 84600 AS is_busy, \
         multiIf(state = 'user', if(is_busy, 0.95, 0.2), state = 'idle', if(is_busy, 0.01, 0.7), 0.005) AS value \
         FROM numbers(11520)",
    )
    .await?;
    // An hour of forty containers, busier the higher their number. The seventh peaks in the last
    // minute, and the last one stopped in the middle.
    store(
        &client,
        ("container.cpu.utilization", "Gauge"),
        start,
        "value",
        "SELECT intDiv(number, 40) * 60 AS seconds, number % 40 AS container, \
         map('resource.container.name', concat('shop-', toString(container))) AS attributes, \
         if(container = 7 AND seconds = 3540, 97, container) AS value \
         FROM numbers(2400) WHERE NOT (container = 39 AND seconds >= 1800)",
    )
    .await?;
    server.clickhouse = Some(client);

    let arguments = json!({ "metricName": "system.cpu.utilization" });
    let told = server
        .told(&member(), "query_metrics", over(start, end, arguments))
        .await?;
    assert!(
        told.starts_with("Avg(system.cpu.utilization) by state, "),
        "{told}"
    );
    assert_eq!(fields(&told, "series").len(), 8, "{told}");
    assert_eq!(
        fields(&told, "series")[..2],
        ["state=user", "state=idle"],
        "{told}"
    );
    for (field, wanted) in [
        ("min", ["0.2", "0.01"]),
        ("max", ["0.95", "0.7"]),
        ("latest", ["0.95", "0.01"]),
    ] {
        assert_eq!(fields(&told, field)[..2], wanted, "{field}: {told}");
    }
    // A place in the trend is a half hour, to the one that begins at the window's end.
    let trend = format!("{}0.95 \u{b7}", "0.2 ".repeat(47));
    assert_eq!(fields(&told, "trend")[0], trend, "{told}");
    assert!(
        told.contains("system.cpu.utilization is reported once per state, so it was read one series per state: "),
        "{told}"
    );

    let arguments = json!({
        "metricName": "container.cpu.utilization", "aggregationType": "Max",
        "groupBy": ["resource.container.name"],
    });
    let window = over(start, start + Duration::hours(1), arguments);
    let told = server.told(&member(), "query_metrics", window).await?;
    let busiest: Vec<String> = std::iter::once(7)
        .chain((31..40).rev())
        .map(|container| format!("resource.container.name=shop-{container}"))
        .collect();
    assert_eq!(fields(&told, "series"), busiest, "{told}");
    assert_eq!(
        fields(&told, "trend")[..2],
        [
            format!("{}97 \u{b7}", "7 ".repeat(11)),
            format!("39 39 39 39 39 39{}", " \u{b7}".repeat(7)),
        ],
        "{told}"
    );
    assert!(
        told.contains("10 series by resource.container.name, the highest peak first. 40 matched; these are the 10 with the highest peak - filter attributes to see the others."),
        "{told}"
    );

    // As it was asked: one state, a host's states in one, both filters, a service with none.
    for (arguments, wanted) in [
        (
            json!({ "attributes": { "state": "idle" }, "aggregationType": "Max" }),
            "value=0.7\n",
        ),
        (
            json!({ "attributes": { "state": "idle" } }),
            "One series per CPU state (user, system, idle, wait, ...).",
        ),
        (
            json!({ "groupBy": ["resource.host.name"] }),
            "Warning: system.cpu.utilization is reported once per state, and this read did not split it, so each series averages every state - add \"state\" to groupBy, or filter attributes on one state.",
        ),
        (
            json!({ "attributes": { "state": "idle" }, "entityId": CHECKOUT, "aggregationType": "Min" }),
            "value=0.01\n",
        ),
        (
            json!({ "attributes": { "state": "idle" }, "entityId": PAYMENTS }),
            "(no rows found)",
        ),
    ] {
        let mut asked = arguments.clone();
        asked["metricName"] = json!("system.cpu.utilization");
        let told = server
            .told(&member(), "query_metrics", over(start, end, asked))
            .await?;
        assert!(told.contains(wanted), "{arguments}: {told}");
    }
    Ok(())
}

#[tokio::test]
async fn a_namespaces_messages_are_the_sum_of_its_queues() -> TestResult {
    const ORDERS: &str =
        "/subscriptions/s1/resourceGroups/shop/providers/Microsoft.ServiceBus/namespaces/orders";
    const WEB: &str =
        "/subscriptions/s1/resourceGroups/shop/providers/Microsoft.Compute/virtualMachines/web-01";
    const COMING_IN: &str = "azure_incomingmessages_total";
    const WAITING: &str = "azure_activemessages_average";
    const CPU: &str = "azure_percentage cpu_average";
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    let (_ch, client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let start = hours_ago(24)?;
    let end = start + Duration::hours(24);
    // Three queues, each read every minute: ten, twenty and thirty messages.
    for (metric, resource) in [(COMING_IN, ORDERS), (WAITING, ORDERS), (CPU, WEB)] {
        store(
            &client,
            (metric, "Gauge"),
            start,
            "value",
            &format!(
                "SELECT intDiv(number, 3) * 60 AS seconds, number % 3 + 1 AS queue, \
                 map('azuremonitor.resource_id', '{resource}', 'metadata_entityname', concat('q', toString(queue))) AS attributes, \
                 queue * 10 AS value FROM numbers(4320)"
            ),
        )
        .await?;
    }
    server.clickhouse = Some(client);
    let last = |minutes: i64| (end - Duration::minutes(minutes), end);
    let by_queue = json!({ "groupBy": ["metadata_entityname"] });
    for (metric, resource, (from, to), more, aggregation, row, said) in [
        (COMING_IN, ORDERS, (start, end), json!({}), "Sum", "value=900", "Read with Sum: the Service Bus Namespace \"orders\" reports azure_incomingmessages_total once per queue and topic, and their Sum is its own total, the number its Metrics tab shows (their Avg would be the average queue)."),
        (WAITING, ORDERS, last(60), json!({}), "Sum", "value=60", "Read with Sum: "),
        (WAITING, ORDERS, (start, end), json!({}), "Avg", "value=20", "For the Service Bus Namespace \"orders\"'s total, read a window short enough to be read by the minute, with aggregationType Sum."),
        (COMING_IN, ORDERS, last(60), json!({ "aggregationType": "Avg" }), "Avg", "value=20", "read it with aggregationType Sum."),
        // Read in parts, it is judged by the parts' own buckets: of a minute, and of five.
        (WAITING, ORDERS, last(30), by_queue.clone(), "Sum", "series=metadata_entityname=q3 | min=30", "Read with Sum: "),
        (WAITING, ORDERS, last(60), by_queue, "Avg", "series=metadata_entityname=q3 | min=30", "FiveMinutes intervals hold several minutes of each."),
    ] {
        let mut arguments = more.clone();
        arguments["metricName"] = json!(metric);
        arguments["attributes"] = json!({ "azuremonitor.resource_id": resource });
        let told = server
            .told(&member(), "query_metrics", over(from, to, arguments))
            .await?;
        assert!(told.starts_with(&format!("{aggregation}({metric})")), "{told}");
        assert!(told.contains(row) && told.contains(said), "{more}: {told}");
    }
    // A machine's CPU is the average it always was, and nothing is said of it.
    let arguments = json!({ "metricName": CPU, "attributes": { "azuremonitor.resource_id": WEB } });
    let told = server
        .told(&member(), "query_metrics", over(start, end, arguments))
        .await?;
    assert!(told.starts_with(&format!("Avg({CPU}), ")), "{told}");
    assert!(!told.contains("Metrics tab"), "{told}");
    Ok(())
}

#[tokio::test]
async fn the_volume_of_logs_is_a_row_for_each_time_to_the_last() -> TestResult {
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    let (_ch, client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let start = hours_ago(24)?;
    let severities = ["Debug", "Error", "Fatal", "Information", "Warning"];
    let mut lines: Vec<Value> = Vec::new();
    for half_hour in 0..48 {
        let at = start + Duration::minutes(half_hour * 30 + 5);
        for severity in severities {
            // Seven fatal ones at the very end.
            let count = if (half_hour, severity) == (47, "Fatal") {
                7
            } else {
                1
            };
            lines.extend((0..count).map(|n| {
                let id = format!("{half_hour}-{severity}-{n}");
                log(PROJECT_A, CHECKOUT, &id, at, severity, "a line", json!({}))
            }));
        }
    }
    insert(&client, "LogItemV3", &lines).await?;
    server.clickhouse = Some(client);
    let window = |more: Value| over(start, start + Duration::hours(24), more);
    let told = server
        .told(&member(), "log_histogram", window(json!({})))
        .await?;
    let rows: Vec<&str> = told.lines().skip(1).collect();
    let wanted: Vec<String> = (0..48)
        .map(|half_hour| {
            format!(
                "- time={} | Debug=1 | Error=1 | Fatal={} | Information=1 | Warning=1",
                iso(start + Duration::minutes(half_hour * 30)),
                if half_hour == 47 { 7 } else { 1 }
            )
        })
        .collect();
    assert_eq!(rows, wanted);

    // The severities that were asked for, the text and the service.
    for (more, wanted) in [
        (json!({ "severityTexts": ["Fatal", " "] }), 48),
        (json!({ "severityTexts": [" "] }), 48),
        (json!({ "bodySearchText": "A LINE" }), 48),
        (json!({ "bodySearchText": "another" }), 0),
        (json!({ "serviceId": CHECKOUT }), 48),
        (json!({ "serviceId": PAYMENTS }), 0),
    ] {
        let told = server
            .told(&member(), "log_histogram", window(more.clone()))
            .await?;
        assert_eq!(fields(&told, "time").len(), wanted, "{more}: {told}");
    }
    Ok(())
}

/// Nobody a request names is anybody here: who reads is told by the server itself.
struct Nobody;

#[async_trait]
impl CallerResolver for Nobody {
    async fn resolve_caller(
        &self,
        _request: &Parts,
        _body: Option<&Value>,
    ) -> Result<CallerContext, AnalyticsApiError> {
        Err(AnalyticsApiError::NotAuthenticated("Nobody.".to_string()))
    }
}

/// A project may keep addresses as a hash. Whoever asks for one finds what it is hashed in, with
/// the server's own key.
#[tokio::test]
async fn an_address_finds_the_logs_and_spans_it_is_hashed_in() -> TestResult {
    const SECRET: &str = "the-addresses-of-a-test";
    const ADDRESS: &str = "203.0.113.7";
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    let (_ch, client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    for table in ["LogScrubRule", "TraceScrubRule"] {
        let rule = json!({
            "name": "Hash addresses", "patternType": "ipAddress", "scrubAction": "hash",
        });
        insert_row(&server.pool, table, record(PROJECT_A, rule)).await?;
    }
    let at = Utc::now() - Duration::minutes(20);
    let hashed = scrub_hash_token_of_ip(SECRET, PROJECT_A, ADDRESS);
    let body = format!("refused {hashed}");
    let line = |id: &str, body: &str| log(PROJECT_A, CHECKOUT, id, at, "INFO", body, json!({}));
    insert(
        &client,
        "LogItemV3",
        &[line("l1", &body), line("l2", "accepted")],
    )
    .await?;
    let trace = "0af7651916cd43dd8448eb211c80319c";
    let of = |id: &str, name: &str| span(PROJECT_A, CHECKOUT, trace, id, "", name, at, 10, false);
    insert(
        &client,
        "SpanItemV3",
        &[of("a1", &format!("GET /{hashed}")), of("b1", "GET /cart")],
    )
    .await?;
    let state = AnalyticsApiState::new(client, Arc::new(Nobody))
        .with_pg_pool(server.pool.clone())
        .with_encryption_secret(SECRET);
    server.reads =
        SharedToolReads::default().with_telemetry(AnalyticsReads::of(&state, &server.pool));
    for (tool, argument, field) in [
        ("search_logs", "bodySearchText", "body"),
        ("query_traces", "nameSearchText", "name"),
    ] {
        let told = server
            .told(&member(), tool, json!({ argument: ADDRESS }))
            .await?;
        assert_eq!(fields(&told, field).len(), 1, "{tool}: {told}");
        assert!(told.contains(&hashed), "{tool}: {told}");
    }
    let counted = server
        .told(
            &member(),
            "log_histogram",
            json!({ "bodySearchText": ADDRESS }),
        )
        .await?;
    assert_eq!(fields(&counted, "INFO"), ["1"], "{counted}");
    Ok(())
}

/// What each reader is told of two projects' telemetry: the services whose logs, counts, spans
/// and points it finds, whose attributes and feature flags are named, and whose metrics it has
/// judged.
#[tokio::test]
async fn whoever_reads_is_told_of_what_they_may_see_alone() -> TestResult {
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    let (_ch, client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let at = Utc::now() - Duration::minutes(20);
    let trace = "0af7651916cd43dd8448eb211c80319c";
    let services = [
        (PROJECT_A, CHECKOUT, "checkout"),
        (PROJECT_A, PAYMENTS, "payments"),
        (PROJECT_B, BILLING, "billing"),
    ];
    // Each names an attribute of its own.
    let logs = services.map(|(project, service, name)| {
        let attributes = json!({ name: "yes" });
        log(project, service, name, at, "ERROR", name, attributes)
    });
    insert(&client, "LogItemV3", &logs).await?;
    let spans = services.map(|(project, service, name)| {
        let mut span = span(project, service, trace, name, "", name, at, 10, false);
        span["attributes"] = json!({ "feature_flag.key": name, "feature_flag.variant": "on" });
        span["attributeKeys"] = json!(["feature_flag.key", "feature_flag.variant"]);
        span
    });
    insert(&client, "SpanItemV3", &spans).await?;
    let points = services.map(|(project, service, name)| {
        metric_point(project, service, "up", at, 1.0, json!({ "who": name }))
    });
    insert(&client, "MetricItemV3", &points).await?;
    let changes = services
        .map(|(project, service, name)| change(project, Some(service), at, name, json!({})));
    insert(&client, "ChangeEventV1", &changes).await?;
    let samples = services.map(|(project, service, name)| {
        let frame = format!("{name}@src/{name}.ts:1");
        sample(project, service, at, &[&frame])
    });
    insert(&client, "ProfileSampleItemV3", &samples).await?;
    let profiles = services.map(|(project, service, _)| profile(project, service, at, 1));
    insert(&client, "ProfileItemV3", &profiles).await?;
    server.clickhouse = Some(client);

    let everything = InteractionProps {
        is_multi_tenant_request: true,
        ..InteractionProps::root()
    };
    let project = ReadAudience::of_project(Uuid::parse_str(PROJECT_A)?);
    // Payments is set apart for some of the people who read what this run writes.
    let for_all_readers = ReadAudience {
        telemetry_blocked_ids: vec![PAYMENTS.to_owned()],
        ..project.clone()
    };
    let labelled = UserPermission::allow("ProjectMember").with_labels([STOREFRONT_LABEL]);
    let both = vec!["checkout", "payments"];
    for (who, props, wanted) in [
        ("a member", member(), both.clone()),
        ("OneUptime", InteractionProps::root(), both.clone()),
        ("OneUptime, of every project", everything, both.clone()),
        (
            "a server admin",
            InteractionProps::master_admin(Some(USER)),
            both.clone(),
        ),
        ("a run", project.read_props(), both),
        (
            "a labelled member",
            person(vec![labelled]),
            vec!["checkout"],
        ),
        (
            "a run for all readers",
            for_all_readers.read_props(),
            vec!["checkout"],
        ),
    ] {
        let found = |told: String, field: &'static str| {
            let mut found: Vec<String> = fields(&told, field)
                .into_iter()
                .map(|name| name.rsplit('=').next().unwrap_or(name).to_owned())
                .collect();
            found.sort_unstable();
            found
        };
        let read = |tool: &'static str, arguments: Value| {
            let (server, props) = (&server, &props);
            async move { server.told(props, tool, arguments).await }
        };
        let told = read("search_logs", json!({})).await?;
        assert_eq!(found(told, "body"), wanted, "{who}: logs");
        let told = read("log_histogram", json!({})).await?;
        assert_eq!(
            fields(&told, "ERROR"),
            [wanted.len().to_string()],
            "{who}: {told}"
        );
        let told = read("query_traces", json!({})).await?;
        assert_eq!(found(told, "name"), wanted, "{who}: traces");
        let told = read("get_trace", json!({ "traceId": trace })).await?;
        assert!(
            told.starts_with(&format!("Trace {trace} ({} span", wanted.len())),
            "{who}: {told}"
        );
        for (_, _, name) in services {
            let is_told = told.contains(&format!("- {name} (10ms)"));
            assert_eq!(is_told, wanted.contains(&name), "{who}: {told}");
        }
        let arguments = json!({ "metricName": "up", "groupBy": ["who"] });
        let told = read("query_metrics", arguments).await?;
        assert_eq!(found(told, "series"), wanted, "{who}: metrics");
        let told = read("get_profile_hotspots", json!({})).await?;
        assert_eq!(found(told, "function"), wanted, "{who}: profiles");
        // A change is told with its service's name.
        let told = read("recent_changes", json!({})).await?;
        let named: Vec<String> = wanted
            .iter()
            .map(|name| format!("{name}: {name}"))
            .collect();
        assert_eq!(found(told, "detail"), named, "{who}: changes");
        let told = read("lookup_context", json!({ "type": "attributeKeys" })).await?;
        let keys = format!(
            "Log attribute keys ({} found)\n{}",
            wanted.len(),
            wanted.join("\n")
        );
        assert_eq!(told, keys, "{who}: attributes");
        let told = read("query_feature_flag_impact", json!({})).await?;
        assert_eq!(found(told, "flagKey"), wanted, "{who}: feature flags");
        // A metric is judged by all that is measured of it: who does not read all of that names a
        // service they read.
        for (entity, is_judged) in [
            (None, wanted.len() == 2),
            (Some(CHECKOUT), true),
            (Some(PAYMENTS), wanted.len() == 2),
        ] {
            let arguments = json!({ "metricName": "up", "entityId": entity });
            match server.answer(&props, "baseline_anomaly", arguments).await? {
                Ok(judged) => {
                    let has_judged = judged.text.contains("verdict=insufficient baseline data");
                    assert!(is_judged && has_judged, "{who}, {entity:?}: {judged:?}");
                }
                Err(why) => {
                    assert!(!is_judged, "{who}, {entity:?}: {why}");
                    assert!(why.contains("Pass entityId set to"), "{who}: {why}");
                }
            }
        }
        // Another project's service is nothing, whoever asks for it by its id.
        for (tool, arguments, field) in [
            ("search_logs", json!({ "serviceId": BILLING }), "body"),
            ("log_histogram", json!({ "serviceId": BILLING }), "time"),
            ("query_traces", json!({ "serviceId": BILLING }), "name"),
            (
                "query_metrics",
                json!({ "metricName": "up", "entityId": BILLING }),
                "timestamp",
            ),
            (
                "get_profile_hotspots",
                json!({ "serviceId": BILLING }),
                "function",
            ),
            ("recent_changes", json!({ "serviceId": BILLING }), "detail"),
        ] {
            let told = read(tool, arguments).await?;
            assert_eq!(fields(&told, field).len(), 0, "{who}, {tool}: {told}");
        }
    }

    // Without a permission that reads it, the telemetry is not asked for.
    let incidents = person(vec![UserPermission::allow("ReadProjectIncident")]);
    for (tool, arguments) in [
        ("search_logs", json!({})),
        ("log_histogram", json!({})),
        ("query_traces", json!({})),
        ("get_trace", json!({ "traceId": trace })),
        ("query_metrics", json!({ "metricName": "up" })),
        ("top_exceptions", json!({})),
        ("get_profile_hotspots", json!({})),
        ("recent_changes", json!({})),
        ("security_event_summary", json!({})),
        ("lookup_context", json!({ "type": "attributeKeys" })),
        ("baseline_anomaly", json!({ "metricName": "up" })),
        ("query_feature_flag_impact", json!({})),
    ] {
        let refused = server.answer(&incidents, tool, arguments).await??;
        assert!(!refused.success, "{tool}: {refused:?}");
        assert!(refused.text.contains(tool), "{tool}: {refused:?}");
        assert!(!refused.text.contains("checkout"), "{tool}: {refused:?}");
    }
    Ok(())
}
