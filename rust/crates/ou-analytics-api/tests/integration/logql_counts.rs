//! What a LogQL metric query counts, on a real ClickHouse server (`OU_TEST_CLICKHOUSE_URL`;
//! skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): every log of every window, whatever
//! second the windows begin at, or a refusal that says how to ask for less.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::Router;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Value};

use crate::common::{owner_headers, send_json, HeaderCallers, TEST_SERVICE_ID, TEST_TENANT_ID};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// 2026-05-14 16:06:07.250, in milliseconds.
const OPENED_MS: i64 = 1_778_774_767_250;
const SECOND_MS: i64 = 1_000;
const MINUTE_MS: i64 = 60 * SECOND_MS;
const HOUR_MS: i64 = 60 * MINUTE_MS;

fn router(clickhouse: &ClickHouseClient) -> Router {
    analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse.clone(),
        Arc::new(HeaderCallers),
    )))
}

/// Adds `count` logs of the test project. `written_ms`, `attributes`, `severity` and `body` say in
/// SQL what a log has by its `number`: when it was written, in milliseconds after `OPENED_MS` (and
/// a nanosecond or two), and its columns.
async fn add_logs(
    clickhouse: &ClickHouseClient,
    count: u64,
    [written_ms, attributes, severity, body]: [&str; 4],
) -> TestResult {
    let sql = format!(
        "INSERT INTO LogItemV3 (_id, createdAt, projectId, primaryEntityId, retentionDate, time, \
         timeUnixNano, attributes, severityNumber, body) \
         SELECT toString(number), now(), '{TEST_TENANT_ID}', '{TEST_SERVICE_ID}', \
         toDateTime('2099-01-01 00:00:00'), toDateTime64(intDiv(ns, 1000000000), 9, 'UTC'), ns, \
         {attributes}, {severity}, {body} FROM (SELECT number, \
         toUInt64(({OPENED_MS} + ({written_ms})) * 1000000 + number % 3) AS ns \
         FROM numbers({count}))"
    );
    clickhouse.execute(&sql).await?;
    Ok(())
}

/// What `query` is answered, at one time or at each step of a range.
async fn ask(
    router: &Router,
    query: &str,
    times: Value,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let route = if times.get("time").is_some() {
        "query"
    } else {
        "query_range"
    };
    let mut body = times;
    body["query"] = json!(query);
    let path = format!("/loki/loki/api/v1/{route}");
    send_json(router, Method::POST, &path, &owner_headers(), Some(body)).await
}

fn ns(ms: i64) -> String {
    format!("{ms}000000")
}

fn range(start_ms: i64, end_ms: i64, step_ms: i64) -> Value {
    json!({ "start": ns(start_ms), "end": ns(end_ms), "step": format!("{step_ms}ms") })
}

fn at(time_ms: i64) -> Value {
    json!({ "time": ns(time_ms) })
}

/// A sample: when, in milliseconds, and its value.
type Sample = (i64, f64);

/// The samples of each series in an answer, by its labels.
async fn series(
    router: &Router,
    query: &str,
    times: Value,
) -> Result<BTreeMap<String, Vec<Sample>>, Box<dyn std::error::Error>> {
    let (status, answer) = ask(router, query, times).await?;
    assert_eq!(status, StatusCode::OK, "{query}: {answer}");
    let answer: Value = serde_json::from_str(&answer)?;
    let sample = |sample: &Value| {
        let ms = (sample[0].as_f64()? * 1_000.0).round() as i64;
        Some((ms, sample[1].as_str()?.parse().ok()?))
    };
    let found = answer["data"]["result"].as_array().into_iter().flatten();
    Ok(found
        .map(|series| {
            let samples = match series["values"].as_array() {
                Some(values) => values.iter().filter_map(sample).collect(),
                None => sample(&series["value"]).into_iter().collect(),
            };
            let labels = series["metric"].as_object().into_iter().flatten();
            let labels: Vec<&str> = labels.filter_map(|(_, value)| value.as_str()).collect();
            (labels.join("/"), samples)
        })
        .collect())
}

/// The value of an answer of one series at one time.
async fn value(
    router: &Router,
    query: &str,
    time_ms: i64,
) -> Result<f64, Box<dyn std::error::Error>> {
    let found = series(router, query, at(time_ms)).await?;
    let mut values = found.into_values().flatten();
    match (values.next(), values.next()) {
        (Some((_, value)), None) => Ok(value),
        other => Err(format!("{query}: expected one value, got {other:?}").into()),
    }
}

/// 12 services write a log of each of 4 levels a minute: a day of it at a point a minute is
/// 69,168 counts, and every one of them is in the answer, to its last minute.
#[tokio::test]
async fn a_day_of_logs_is_counted_to_its_end() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    add_logs(
        &clickhouse,
        26 * 60 * 48,
        [
            "intDiv(number, 48) * 60000 - 1000",
            "map('resource.service.name', concat('svc-', toString(number % 12)))",
            "[5, 9, 13, 17][intDiv(number, 12) % 4 + 1]",
            "'a line'",
        ],
    )
    .await?;
    let router = router(&clickhouse);
    let day = || range(OPENED_MS + HOUR_MS, OPENED_MS + 25 * HOUR_MS, MINUTE_MS);
    let counts = r#"(count_over_time({service_name=~"svc.+"}[1m]))"#;

    for (labels, series_count, each) in [
        ("service_name", 12, 4.0),
        ("service_name, detected_level", 48, 1.0),
    ] {
        let query = format!("sum by ({labels}) {counts}");
        let found = series(&router, &query, day()).await?;
        assert_eq!(found.len(), series_count, "{query}");
        for (labels, samples) in &found {
            assert_eq!(samples.len(), 24 * 60 + 1, "{query}: {labels}");
            assert_eq!(samples.last(), Some(&(OPENED_MS + 25 * HOUR_MS, each)));
            assert!(samples.iter().all(|(_, value)| *value == each), "{labels}");
        }
    }

    // A chart that names no step has a point for each 250th of its range.
    let six_hours = json!({
        "start": ns(OPENED_MS + HOUR_MS),
        "end": ns(OPENED_MS + 7 * HOUR_MS),
    });
    let found = series(&router, &format!("sum {counts}"), six_hours).await?;
    let samples = found.values().next().ok_or("no series")?;
    assert_eq!(samples.len(), 252);
    assert_eq!(samples[1].0 - samples[0].0, 86 * SECOND_MS);
    Ok(())
}

/// Each point holds the logs of `(t - range - offset, t - offset]`, to the nanosecond, whatever
/// second it is at: the same as a count in SQL, where ClickHouse counts the windows and where the
/// logs are read for them.
#[tokio::test]
async fn a_point_counts_its_window_exactly() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    // Over three hours, at any millisecond of them, and some on the edges of windows.
    let written = "multiIf(number % 10 = 0, (number % 97) * 90000, \
                   cityHash64(number) % 10800000)";
    let logs = [written, "map('app', 'web')", "9", "repeat('x', number % 7)"];
    add_logs(&clickhouse, 3_000, logs).await?;
    let router = router(&clickhouse);

    for (range_ms, offset_ms, start_ms, end_ms, step_ms) in [
        (HOUR_MS, 0, 65 * MINUTE_MS, 3 * HOUR_MS + 1, 90 * SECOND_MS),
        (
            HOUR_MS,
            17 * MINUTE_MS + 3,
            70 * MINUTE_MS + 13,
            3 * HOUR_MS,
            7 * MINUTE_MS + 1,
        ),
        (1_500, 0, HOUR_MS + 250, HOUR_MS + 3 * MINUTE_MS, 700),
        (1_500, 333, HOUR_MS, HOUR_MS + 2 * MINUTE_MS, 1_500),
        // Time between the windows, that is in none.
        (
            MINUTE_MS,
            0,
            11 * SECOND_MS,
            3 * HOUR_MS,
            5 * MINUTE_MS + 777,
        ),
        // Before the first log, and after the last one.
        (
            5 * MINUTE_MS,
            0,
            -10 * MINUTE_MS,
            20 * MINUTE_MS,
            30 * SECOND_MS,
        ),
        (
            5 * MINUTE_MS,
            0,
            170 * MINUTE_MS,
            200 * MINUTE_MS,
            30 * SECOND_MS,
        ),
    ] {
        let (start_ms, end_ms) = (OPENED_MS + start_ms, OPENED_MS + end_ms);
        let times: Vec<i64> = (start_ms..=end_ms)
            .step_by(usize::try_from(step_ms)?)
            .collect();
        let rows = clickhouse
            .query_json_rows::<Value>(&format!(
                "SELECT toFloat64(t) AS t, toFloat64(countIf(is_in)) AS lines, \
                 toFloat64(sumIf(length(assumeNotNull(body)), is_in)) AS bytes FROM \
                 (SELECT t, body, timeUnixNano > (t - {range_ms} - {offset_ms}) * 1000000 \
                 AND timeUnixNano <= (t - {offset_ms}) * 1000000 AS is_in \
                 FROM LogItemV3 ARRAY JOIN {times:?} AS t) GROUP BY t ORDER BY t"
            ))
            .await?;
        assert_eq!(rows.len(), times.len());
        let counted: Vec<(i64, f64, f64)> = rows
            .iter()
            .filter_map(|row| {
                let t = row["t"].as_f64()? as i64;
                Some((t, row["lines"].as_f64()?, row["bytes"].as_f64()?))
            })
            .collect();
        assert_eq!(counted.len(), times.len());
        let seconds = range_ms as f64 / 1_000.0;
        let window = match offset_ms {
            0 => format!("[{range_ms}ms]"),
            _ => format!("[{range_ms}ms] offset {offset_ms}ms"),
        };

        // Counted in ClickHouse, and here: it does not read a label filter.
        for pipeline in ["", r#" | app="web""#] {
            for (function, value_of) in [
                (
                    "count_over_time",
                    &(|lines: f64, _: f64| lines) as &dyn Fn(f64, f64) -> f64,
                ),
                ("rate", &|lines, _| lines / seconds),
                ("bytes_over_time", &|_, bytes| bytes),
                ("bytes_rate", &|_, bytes| bytes / seconds),
            ] {
                let query = format!(r#"sum({function}({{app="web"}}{pipeline} {window}))"#);
                let expected: Vec<Sample> = counted
                    .iter()
                    .filter(|(_, lines, _)| *lines > 0.0)
                    .map(|(t, lines, bytes)| (*t, value_of(*lines, *bytes)))
                    .collect();
                let found = series(&router, &query, range(start_ms, end_ms, step_ms)).await?;
                let found = found.into_values().next().unwrap_or_default();
                assert_eq!(found, expected, "{query} every {step_ms} ms");

                // At one time, the first and the last.
                for (t, lines, bytes) in counted.first().into_iter().chain(counted.last()) {
                    let found = series(&router, &query, at(*t)).await?;
                    let found = found.into_values().next().unwrap_or_default();
                    let expected = (*lines > 0.0).then(|| (*t, value_of(*lines, *bytes)));
                    assert_eq!(found, Vec::from_iter(expected), "{query} at {t}");
                }
            }

            let query = format!(r#"absent_over_time({{app="web"}}{pipeline} {window})"#);
            let expected: Vec<Sample> = counted
                .iter()
                .filter(|(_, lines, _)| *lines == 0.0)
                .map(|(t, ..)| (*t, 1.0))
                .collect();
            let found = series(&router, &query, range(start_ms, end_ms, step_ms)).await?;
            let found = found.into_values().next().unwrap_or_default();
            assert_eq!(found, expected, "{query} every {step_ms} ms");
        }
    }
    Ok(())
}

/// What `absent_over_time` answers has the labels that its selector gives a value and has no other
/// matcher for, as Loki's answer (#19972).
#[tokio::test]
async fn an_absence_has_the_labels_its_selector_gives_one_value() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let router = router(&clickhouse);
    let web = json!({ "app": "web" });
    for (selector, labels) in [
        (r#"app="web""#, &web),
        (
            r#"app="web", env="prod""#,
            &json!({ "app": "web", "env": "prod" }),
        ),
        (r#"app="web", env=~"prod|test""#, &web),
        (r#"app="web", env="""#, &web),
        (r#"app="web", env="prod", env!="test""#, &web),
        (r#"app="web", env!="test", env="prod""#, &web),
        (r#"app="web", env="prod", env="test""#, &web),
        (r#"app="web", app=~"w.+""#, &json!({})),
    ] {
        let query = format!("absent_over_time({{{selector}}}[1h])");
        let (status, answer) = ask(&router, &query, at(OPENED_MS)).await?;
        assert_eq!(status, StatusCode::OK, "{query}: {answer}");
        let answer: Value = serde_json::from_str(&answer)?;
        assert_eq!(&answer["data"]["result"][0]["metric"], labels, "{query}");
    }
    Ok(())
}

/// An aggregation works over the series of the labels it reads, not over the levels of the logs:
/// 240 logs an hour of `web`, 180 of them errors, are 240 whichever way they are taken together.
#[tokio::test]
async fn an_aggregation_does_not_work_over_levels() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let logs = [
        "(number + 1) * 14900",
        "map('resource.service.name', 'web')",
        "if(number % 4 = 0, 9, 13 + number % 4)",
        "'a line'",
    ];
    add_logs(&clickhouse, 240, logs).await?;
    let router = router(&clickhouse);
    let now = OPENED_MS + HOUR_MS;

    for by in ["", " by (service_name)"] {
        for (aggregation, expected) in [
            ("sum", 240.0),
            ("avg", 240.0),
            ("min", 240.0),
            ("max", 240.0),
            ("count", 1.0),
            ("stddev", 0.0),
            ("stdvar", 0.0),
        ] {
            let query =
                format!(r#"{aggregation}{by} (count_over_time({{service_name="web"}}[1h]))"#);
            assert_eq!(value(&router, &query, now).await?, expected, "{query}");
        }
        let query = format!(r#"avg{by} (rate({{service_name="web"}}[1h]))"#);
        assert_eq!(
            value(&router, &query, now).await?,
            240.0 / 3_600.0,
            "{query}"
        );
    }

    // Asked by level, it is by level.
    let query = r#"sum by (detected_level) (count_over_time({service_name="web"}[1h]))"#;
    let found = series(&router, query, at(now)).await?;
    let warnings = found.get("warn").and_then(|samples| samples.first());
    assert_eq!(warnings.map(|(_, value)| *value), Some(180.0), "{found:?}");
    Ok(())
}

/// A rate is over its whole range, also of a service that has logged for the last minutes only.
#[tokio::test]
async fn a_rate_of_logs_is_over_its_whole_range() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let logs = ["number * 3000", "map('app', 'new')", "9", "'a line'"];
    add_logs(&clickhouse, 90, logs).await?;
    let router = router(&clickhouse);
    for query in [
        r#"rate({app="new"}[1h])"#,
        r#"rate({app="new"} | app="new" [1h])"#,
    ] {
        let found = value(&router, query, OPENED_MS + 5 * MINUTE_MS).await?;
        assert_eq!(found, 90.0 / 3_600.0, "{query}");
    }
    Ok(())
}

/// The most active of 30,000 users is found, and every one of them is counted.
#[tokio::test]
async fn the_most_active_of_many_users_is_found() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let logs = [
        "number * 10",
        "map('app', 'shop', 'user_id', if(number % 300 = 7, 'u-top', concat('u-', toString(number % 30000))))",
        "9",
        "'a line'",
    ];
    add_logs(&clickhouse, 41_700, logs).await?;
    let router = router(&clickhouse);
    let per_user = r#"sum by (user_id) (count_over_time({app="shop"}[24h]))"#;
    let now = OPENED_MS + HOUR_MS;

    let query = format!("topk(1, {per_user})");
    let found = series(&router, &query, at(now)).await?;
    assert_eq!(
        found,
        BTreeMap::from([("u-top".to_string(), vec![(now, 139.0)])])
    );
    let query = format!("count({per_user})");
    assert_eq!(value(&router, &query, now).await?, 29_901.0);
    Ok(())
}

/// As in Loki, an answer of more than 500 series is refused, at one time and over a range. An
/// answer that is worked out from more of them is not.
#[tokio::test]
async fn a_metric_query_answers_500_series_at_most() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    // Two logs of each of 501 users, a minute apart.
    let logs = [
        "intDiv(number, 501) * 60000 + number % 501 * 10",
        "map('app', 'shop', 'user_id', toString(number % 501))",
        "9",
        "'a line'",
    ];
    add_logs(&clickhouse, 1_002, logs).await?;
    let router = router(&clickhouse);
    let now = OPENED_MS + 2 * MINUTE_MS;
    let refusal = "maximum of series (500) reached for a single query. Aggregate it, such as sum \
                   by (level) (...), or ask for the largest, such as topk(10, ...).\n";

    let per_user = r#"sum by (user_id) (count_over_time({app="shop"}[1h]))"#;
    for query in [
        r#"count_over_time({app="shop"}[1h])"#,
        r#"count_over_time({app="shop"} | line_format "{{.user_id}}" |~ "." [1h])"#,
        per_user,
    ] {
        for times in [at(now), range(now, now + 10 * MINUTE_MS, MINUTE_MS)] {
            let (status, answer) = ask(&router, query, times).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {answer:.200}");
            assert_eq!(answer, refusal, "{query}");
        }
    }
    for (query, count) in [
        (
            r#"count_over_time({app="shop", user_id!="500"}[1h])"#.to_string(),
            500,
        ),
        (format!("count({per_user})"), 1),
        (format!("{per_user} > 2"), 0),
    ] {
        for times in [at(now), range(now, now + 10 * MINUTE_MS, MINUTE_MS)] {
            let found = series(&router, &query, times).await?;
            assert_eq!(found.len(), count, "{query}");
        }
    }
    let found = series(&router, &format!("topk(500, {per_user})"), at(now)).await?;
    assert_eq!(found.len(), 500);

    // Over a range the series of all its steps count: here 250 of one, and 251 of the next.
    let query = r#"sum by (user_id) (count_over_time({app="shop"}[2510ms]))"#;
    let steps = [OPENED_MS + 2_495, OPENED_MS + 5_005];
    for (step, count) in steps.into_iter().zip([250, 251]) {
        assert_eq!(series(&router, query, at(step)).await?.len(), count);
    }
    let (status, answer) = ask(&router, query, range(steps[0], steps[1], 2_510)).await?;
    assert_eq!(
        (status, answer.as_str()),
        (StatusCode::BAD_REQUEST, refusal)
    );
    Ok(())
}

/// A count of more label sets than the server reads, or over more lines, is refused with what to
/// change, at one time and over a range: a part of the answer is a wrong answer.
#[tokio::test]
async fn a_count_too_large_is_refused_not_cut() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let logs = [
        "(number + 1) * 10",
        "map('app', 'bulk', 'request_id', toString(number))",
        "9",
        "'{\"status\":500}'",
    ];
    add_logs(&clickhouse, 210_000, logs).await?;
    // 70 lines of a megabyte.
    let logs = [
        "number * 10",
        "map('app', 'long')",
        "9",
        "repeat(toString(number % 10), 1000000)",
    ];
    add_logs(&clickhouse, 70, logs).await?;
    let router = router(&clickhouse);
    let now = OPENED_MS + HOUR_MS;
    let lines_too_long = "the logs this query reads are more than 64\u{a0}MB. Ask for fewer lines (a lower limit), a shorter time range, or add label matchers or line filters.\n";

    for (query, refusal) in [
        (
            r#"count_over_time({app="bulk"}[1h])"#,
            "the query counts more than 200,000 label sets and time buckets. Aggregate it, such as sum by (level) (...), add label matchers, or shorten the time range.\n",
        ),
        (
            r#"sum(count_over_time({app="bulk"} | json | status>=500 [1h]))"#,
            "the query reads more than 100,000 log lines. Add label matchers or line filters, shorten the time range, or count with line filters alone, which OneUptime counts where the logs are.\n",
        ),
        (
            r#"sum(count_over_time({app="long"} | app="long" [1h]))"#,
            lines_too_long,
        ),
    ] {
        for times in [at(now), range(now, now + 10 * MINUTE_MS, MINUTE_MS)] {
            let (status, answer) = ask(&router, query, times).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {answer}");
            assert_eq!(answer, refusal, "{query}");
        }
    }

    // So are the lines themselves, when they are too long for one answer.
    for times in [at(now), range(OPENED_MS, now, MINUTE_MS)] {
        let (status, answer) = ask(&router, r#"{app="long"}"#, times).await?;
        let refused = (StatusCode::BAD_REQUEST, lines_too_long);
        assert_eq!((status, answer.as_str()), refused, "{answer:.200}");
    }

    // Taken together where the logs are, it is no trouble.
    let query = r#"sum(count_over_time({app="bulk"} |= "500" [1h]))"#;
    assert_eq!(value(&router, query, now).await?, 210_000.0);
    Ok(())
}

/// Grafana writes every value picked for a variable into one pattern. A query with a thousand of
/// them finds the logs of each, whatever other patterns it has.
#[tokio::test]
async fn a_query_finds_the_logs_of_a_thousand_names() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    // Of 2,000 pods. Every fifth line is of an error, every second one says what it took.
    let logs = [
        "(number + 1) * 10",
        "map('pod', concat('checkout-7d9f8c6b5-', toString(10000 + number % 2000)))",
        "9",
        "concat('{\"status\":', if(number % 5 = 0, '503', '200'), \
         if(number % 2 = 0, ',\"took\":\"12ms\"}', '}'))",
    ];
    add_logs(&clickhouse, 5_000, logs).await?;
    let router = router(&clickhouse);
    let pods = (10_000..11_000).map(|pod| format!("checkout-7d9f8c6b5-{pod}"));
    let pods = format!("{{pod=~\"{}\"}}", pods.collect::<Vec<_>>().join("|"));

    let now = OPENED_MS + 5 * MINUTE_MS;
    for (pipeline, count) in [
        ("", 3_000.0),
        ("| json", 3_000.0),
        (r#"| json | status=~"5..""#, 600.0),
        (r#"| json | status=~"5.." |~ `\d+ms`"#, 300.0),
        (r#"| json | status!~"5.." !~ `\d+ms`"#, 1_200.0),
    ] {
        let query = format!("sum(count_over_time({pods} {pipeline} [5m]))");
        let found = value(&router, &query, now).await?;
        assert_eq!(found, count, "{pipeline}");
    }

    let times = json!({ "start": ns(OPENED_MS), "end": ns(now), "match[]": pods });
    let path = "/loki/loki/api/v1/series";
    let (status, answer) =
        send_json(&router, Method::POST, path, &owner_headers(), Some(times)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let answer: Value = serde_json::from_str(&answer)?;
    assert_eq!(answer["data"].as_array().map(Vec::len), Some(1_000));
    Ok(())
}

/// A pattern means what it does to RE2, wherever a query matches it: ClickHouse does as it counts
/// logs, this server does with the lines and the labels that a query makes.
#[tokio::test]
async fn a_pattern_finds_the_same_logs_wherever_it_is_matched() -> TestResult {
    const TEXTS: [&str; 13] = [
        r#"{"level":"error","took":12}"#,
        "<html> 12ms",
        "web-1.eu",
        "caf",
        "caf\u{e9}",
        "[a] b",
        "a]x",
        "a&b",
        "a{,2}",
        "A\u{a0}\u{663}",
        "a.b\nc",
        "\u{437}\u{430}\u{43a}\u{430}\u{437}",
        "\u{437}\u{430}\u{43a}\u{430}\u{437}\u{44b}",
    ];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let text = format!("['{}'][number + 1]", TEXTS.join("', '"));
    let attributes = format!("map('app', 'web', 'text', {text})");
    let logs = [
        "number * 1000 + 1000",
        attributes.as_str(),
        "9",
        text.as_str(),
    ];
    add_logs(&clickhouse, TEXTS.len() as u64, logs).await?;
    let router = router(&clickhouse);

    for (pattern, found) in [
        (r#"{"level":"error""#, &[0][..]),
        ("a{,2}", &[8]),
        (r"a\Q{,2}", &[8]),
        (r"\Qa.b\E", &[10]),
        (r"[\w-.]+\.eu", &[2]),
        (r"\[[^[]+\]", &[5]),
        ("[]a]x", &[6]),
        ("^[^]]+$", &[0, 1, 2, 3, 4, 7, 8, 9, 10, 11, 12]),
        ("[a&&b]&", &[7]),
        (r"\<html\>", &[1]),
        (r"\101\x{a0}", &[9]),
        ("(?P<1st>a)(?P<1st>&)", &[7]),
        // A character of several bytes that may be missing.
        ("caf\u{e9}?$", &[3, 4]),
        ("(?i)CAF\u{c9}?$", &[3, 4]),
        ("\u{437}\u{430}\u{43a}\u{430}\u{437}\u{44b}?$", &[11, 12]),
        // Classes of ASCII, and of all characters.
        (r"^\w+$", &[3]),
        (r"\d", &[0, 1, 2, 8]),
        (r"\s", &[1, 5, 10]),
        (r"f\b", &[3, 4]),
        ("[[:alpha:]]{5}", &[0]),
        (r"\p{Cyrillic}{6}", &[12]),
        ("a.b.c", &[10]),
        ("(?-s)b.c", &[]),
    ] {
        // For a label it has to match the whole value.
        let whole = if pattern.contains(r"\Q{") {
            pattern.to_string()
        } else {
            format!(".*(?:{pattern}).*")
        };
        for (selector, pipeline, sign, pattern) in [
            ("", "", "|", pattern),
            ("", r#"| line_format "{{.text}}""#, "|", pattern),
            (", text", "", "=", &whole),
            ("", "| text", "=", &whole),
        ] {
            for (sign, is_found) in [(format!("{sign}~"), true), ("!~".to_string(), false)] {
                let matcher = format!("{sign} `{pattern}`");
                let query = if selector.is_empty() {
                    format!(r#"{{app="web"}} {pipeline} {matcher}"#)
                } else {
                    format!(r#"{{app="web"{selector} {matcher}}}"#)
                };
                let query = format!("sum by (text) (count_over_time({query} [1h]))");
                let texts = series(&router, &query, at(OPENED_MS + HOUR_MS)).await?;
                let texts: BTreeSet<&str> = texts.keys().map(String::as_str).collect();
                let all = TEXTS.into_iter().enumerate();
                let expected = all.filter(|(place, _)| found.contains(place) == is_found);
                let expected: BTreeSet<&str> = expected.map(|(_, text)| text).collect();
                assert_eq!(texts, expected, "{query}");
            }
        }
    }
    Ok(())
}

/// A log's own attribute hides its resource's of the same name, so a count by a matcher reads the
/// logs the matcher finds, no more.
#[tokio::test]
async fn a_count_reads_the_logs_its_matchers_find() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let logs = [
        "(number + 1) * 1000",
        "if(number % 3 = 0, map('env', 'prod', 'resource.env', 'test'), map('resource.env', 'test'))",
        "9",
        "'a line'",
    ];
    add_logs(&clickhouse, 30, logs).await?;
    let router = router(&clickhouse);
    for (matcher, count) in [
        (r#"env="test""#, 20.0),
        (r#"env=~"te.+""#, 20.0),
        (r#"env="prod""#, 10.0),
        (r#"env!="prod", env=~".+""#, 20.0),
    ] {
        for pipeline in ["", r#" | env=~".+""#] {
            let query = format!("sum(count_over_time({{{matcher}}}{pipeline} [5m]))");
            let found = value(&router, &query, OPENED_MS + 5 * MINUTE_MS).await?;
            assert_eq!(found, count, "{query}");
        }
    }
    Ok(())
}

/// The lines of one second come in their order, from the start of the range up to its end, which
/// is not in it.
#[tokio::test]
async fn the_lines_of_a_second_come_in_order() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let logs = [
        "(number * 7) % 10",
        "map('app', 'web')",
        "9",
        "toString((number * 7) % 10)",
    ];
    add_logs(&clickhouse, 10, logs).await?;
    let router = router(&clickhouse);
    for (direction, expected) in [("forward", "2 3 4 5 6"), ("backward", "6 5 4 3 2")] {
        let times = json!({
            "start": ns(OPENED_MS + 2),
            "end": ns(OPENED_MS + 7),
            "direction": direction,
        });
        let (status, answer) = ask(&router, r#"{app="web"}"#, times).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let answer: Value = serde_json::from_str(&answer)?;
        let lines = answer["data"]["result"][0]["values"].as_array();
        let lines: Vec<&str> = lines
            .into_iter()
            .flatten()
            .filter_map(|line| line[1].as_str())
            .collect();
        assert_eq!(lines.join(" "), expected, "{direction}");
    }
    Ok(())
}
