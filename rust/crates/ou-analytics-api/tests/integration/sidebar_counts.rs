//! The bars above the lists of logs and spans and the counts beside them (#18232). Of a million
//! rows in ten hours they are the numbers that a count of every row has, and cost ClickHouse a
//! small part of it. On a real ClickHouse server (`OU_TEST_CLICKHOUSE_URL`; skipped without it
//! unless `OU_TEST_REQUIRE_SERVICES=1`).

use crate::common::{
    inlined_statement, most_rows_read, ndjson, owner_headers, send_json, HeaderCallers,
    MockClickHouse, TEST_SERVICE_ID, TEST_TENANT_ID, TIMED_OUT,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Counted = BTreeMap<String, u64>;

const ROWS: u64 = 1_000_000;
const OTHER_SERVICE: &str = "33333333-3333-4000-8000-000000000002";

/// A time of 14 May that begins and ends within a minute, and one of whole minutes, at whose last
/// moment there is a row.
const LONG: [(&str, &str); 2] = [("00:10:20", "09:40:40"), ("00:12:00", "09:39:00")];
const SHORT: (&str, &str) = ("03:10:20", "03:20:40");

/// Whether a row is of [`OTHER_SERVICE`].
const IS_OTHER: &str = "primaryEntityId = '33333333-3333-4000-8000-000000000002'";

/// The bars and the counts of a signal.
struct Explorer {
    table: &'static str,
    /// The time of a row.
    at: &'static str,
    bars: &'static str,
    /// What the answer calls the line of a bar, and which one a row is in.
    line: (&'static str, &'static str),
    counts: &'static str,
    facets: &'static [&'static str],
}

const LOGS: Explorer = Explorer {
    table: "LogItemV3",
    at: "time",
    bars: "/telemetry/logs/histogram",
    line: ("severity", "severityText"),
    counts: "/telemetry/logs/facets",
    facets: &["severityText"],
};

const SPANS: Explorer = Explorer {
    table: "SpanItemV3",
    at: "startTime",
    bars: "/telemetry/traces/histogram",
    line: (
        "series",
        "multiIf(statusCode = 1, 'ok', statusCode = 2, 'error', 'unset')",
    ),
    counts: "/telemetry/traces/facets",
    facets: &["statusCode", "hasException", "isRootSpan", "isEntrySpan"],
};

/// What is asked, which rows it keeps, and which type of spans.
type Asked = (Value, &'static str, &'static str);

/// A million rows, one each 36 milliseconds from midnight to ten o'clock. `columns` have `values`,
/// which the row's `number` tells. They are written in small parts, which take little of the disk
/// while they are made.
async fn store(
    clickhouse: &ClickHouseClient,
    table: &str,
    columns: &str,
    values: &str,
) -> TestResult {
    clickhouse
        .execute(&format!(
            "INSERT INTO {table} (_id, createdAt, projectId, primaryEntityId, retentionDate, \
             attributes, {columns}) \
             WITH toDateTime64('2026-05-14 00:00:00', 9, 'UTC') \
             + toIntervalMillisecond(number * 36) AS at \
             SELECT toString(number), now(), '{TEST_TENANT_ID}', \
             if(number % 4 = 0, '{OTHER_SERVICE}', '{TEST_SERVICE_ID}'), \
             toDateTime('2099-01-01 00:00:00'), \
             map('http.route', concat('/r/', toString(number % 50))), {values} \
             FROM numbers({ROWS}) \
             SETTINGS min_insert_block_size_rows = 100000, min_insert_block_size_bytes = 0"
        ))
        .await?;
    Ok(())
}

/// The first three spans have a name that no other has.
async fn store_spans(clickhouse: &ClickHouseClient) -> TestResult {
    store(
        clickhouse,
        SPANS.table,
        "startTime, startTimeUnixNano, endTime, name, kind, statusCode, isRootSpan, isEntrySpan, \
         hasException",
        "at, toUnixTimestamp64Nano(at), at, \
         if(number < 3, 'POST /refund', concat('GET /r/', toString(number % 50))), \
         if(number % 2 = 0, 'SPAN_KIND_SERVER', 'SPAN_KIND_CLIENT'), \
         [2, 1, 0][number % 3 + 1], number % 5 = 0, number % 5 < 2, number % 7 = 0",
    )
    .await
}

fn router(clickhouse: &ClickHouseClient) -> Router {
    analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse.clone(),
        Arc::new(HeaderCallers),
    )))
}

/// Asks for `parts` of the range.
async fn ask(
    router: &Router,
    path: &str,
    (from, to): (&str, &str),
    parts: [&Value; 2],
) -> Result<Value, Box<dyn std::error::Error>> {
    let mut body = json!({
        "startTime": format!("2026-05-14T{from}Z"),
        "endTime": format!("2026-05-14T{to}Z"),
    });
    for part in parts {
        if let (Some(body), Some(part)) = (body.as_object_mut(), part.as_object()) {
            body.extend(part.clone());
        }
    }
    let headers = owner_headers();
    let (status, answer) =
        send_json(router, Method::POST, path, &headers, Some(body.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{path} {body}: {answer}");
    Ok(serde_json::from_str(&answer)?)
}

/// What `answer` says of each value of `facet` that some row has.
fn counts_of(answer: &Value, facet: &str) -> Counted {
    let values = answer["facets"][facet].as_array().into_iter().flatten();
    values
        .filter_map(|value| {
            let count = value["count"].as_u64().filter(|count| *count > 0)?;
            Some((value["value"].as_str()?.to_string(), count))
        })
        .collect()
}

impl Explorer {
    /// The rows of the range that `condition` keeps, counted one by one for each value of `by`.
    async fn rows_by(
        &self,
        clickhouse: &ClickHouseClient,
        by: &str,
        (from, to): (&str, &str),
        condition: &str,
    ) -> Result<Counted, Box<dyn std::error::Error>> {
        let Self { table, at, .. } = self;
        let rows = clickhouse
            .execute(&format!(
                "SELECT toString({by}) AS counted_by, count() FROM {table} WHERE {condition} \
                 AND {at} >= toDateTime('2026-05-14 {from}', 'UTC') \
                 AND {at} <= toDateTime('2026-05-14 {to}', 'UTC') \
                 GROUP BY counted_by SETTINGS optimize_use_projections = 0"
            ))
            .await?;
        rows.lines()
            .map(|line| {
                let (value, count) = line.split_once('\t').ok_or("a row without a count")?;
                Ok((value.to_string(), count.parse()?))
            })
            .collect()
    }

    /// Compares the bars and the counts with those of the rows.
    async fn check(
        &self,
        clickhouse: &ClickHouseClient,
        range: (&str, &str),
        asked: &Asked,
    ) -> TestResult {
        let (asked, condition, of_the_type) = (&asked.0, asked.1, asked.2);
        let router = router(clickhouse);
        let of_the_list = format!("{condition} AND {of_the_type}");
        let (name, line) = self.line;
        for (bucket, more) in [
            (
                format!("toStartOfInterval({}, INTERVAL 30 MINUTE)", self.at),
                json!({ "bucketSizeInMinutes": 30 }),
            ),
            // Where midnight is half past two of UTC, by its old name: answered as the UTC
            // instant of local midnight (#21760).
            (
                format!(
                    "toTimeZone(toDateTime(toStartOfDay({}, 'America/St_Johns'), 'America/St_Johns'), 'UTC')",
                    self.at
                ),
                json!({ "bucketSizeInMinutes": 1440, "timezone": "Canada/Newfoundland" }),
            ),
        ] {
            let answer = ask(&router, self.bars, range, [asked, &more]).await?;
            let bars: Counted = answer["buckets"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|bar| {
                    let label = format!("{} {}", bar["time"].as_str()?, bar[name].as_str()?);
                    Some((label, bar["count"].as_u64()?))
                })
                .collect();
            let by = format!("concat(replaceOne(toString({bucket}), ' ', 'T'), '.000Z ', {line})");
            assert_eq!(
                bars,
                self.rows_by(clickhouse, &by, range, &of_the_list).await?,
                "{} {range:?} {asked} {more}",
                self.bars
            );
        }

        let facets = json!({ "facetKeys": self.facets });
        let answer = ask(&router, self.counts, range, [asked, &facets]).await?;
        for facet in self.facets {
            // How many spans each type has is counted whichever is chosen.
            let is_type = ["isRootSpan", "isEntrySpan"].contains(facet);
            let condition = if is_type {
                condition
            } else {
                of_the_list.as_str()
            };
            assert_eq!(
                counts_of(&answer, facet),
                self.rows_by(clickhouse, facet, range, condition).await?,
                "{} {range:?} {asked} {facet}",
                self.counts
            );
        }
        for others in ["timedOutFacets", "failedFacets", "sampledFacets"] {
            let is_empty = answer[others] == json!([]) || answer[others] == json!({});
            assert!(is_empty, "{asked}: {answer}");
        }
        Ok(())
    }

    /// Checks what the sums per minute know, and what it cost; then what only the rows do.
    async fn check_all(
        &self,
        clickhouse: &ClickHouseClient,
        known: &[Asked],
        unknown: &[Asked],
    ) -> TestResult {
        for asked in known {
            for range in LONG {
                self.check(clickhouse, range, asked).await?;
            }
        }
        for statement in ["SELECT toStartOf", "SELECT facet, value"] {
            let read = most_rows_read(clickhouse, statement).await?;
            assert!((1..100_000).contains(&read), "{statement} reads {read}");
        }
        for asked in unknown {
            self.check(clickhouse, LONG[0], asked).await?;
        }
        for asked in known.iter().chain(unknown) {
            self.check(clickhouse, SHORT, asked).await?;
        }
        Ok(())
    }
}

#[tokio::test]
async fn bars_and_counts_of_logs_are_exact_and_read_few_rows() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&[LOGS.table]).await?);
    store(
        &clickhouse,
        LOGS.table,
        "time, timeUnixNano, severityText, body",
        "at, toUnixTimestamp64Nano(at), ['Information', 'Error', 'Warning'][number % 3 + 1], \
         if(number % 11 = 0, 'card declined', 'paid')",
    )
    .await?;
    let known = [
        (json!({}), "1", "1"),
        (json!({ "serviceIds": [OTHER_SERVICE] }), IS_OTHER, "1"),
        (
            json!({ "excludedServiceIds": [TEST_SERVICE_ID], "severityTexts": ["Error"] }),
            IS_OTHER,
            "severityText = 'Error'",
        ),
        (
            json!({ "excludedSeverityTexts": ["Error", "Warning"] }),
            "severityText = 'Information'",
            "1",
        ),
    ];
    let unknown = [
        (
            json!({ "severityTexts": ["Error"], "attributes": { "http.route": "/r/7" } }),
            "attributes['http.route'] = '/r/7'",
            "severityText = 'Error'",
        ),
        (
            json!({ "bodySearchText": "declined" }),
            "body = 'card declined'",
            "1",
        ),
    ];
    LOGS.check_all(&clickhouse, &known, &unknown).await
}

#[tokio::test]
async fn bars_and_counts_of_spans_are_exact_and_read_few_rows() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&[SPANS.table]).await?);
    store_spans(&clickhouse).await?;
    let known = [
        (json!({}), "1", "1"),
        (json!({ "rootOnly": true }), "1", "isRootSpan"),
        (
            json!({ "entryOnly": true, "hasException": false, "serviceIds": [OTHER_SERVICE] }),
            "primaryEntityId = '33333333-3333-4000-8000-000000000002' AND NOT hasException",
            "isEntrySpan",
        ),
        (
            json!({ "statusCodes": [2], "hasException": true }),
            "statusCode = 2 AND hasException",
            "1",
        ),
        (
            json!({ "excludedStatusCodes": [0, 1] }),
            "statusCode = 2",
            "1",
        ),
    ];
    let unknown = [
        (
            json!({ "spanNames": ["GET /r/7", "GET /r/8"], "rootOnly": true }),
            "name IN ('GET /r/7', 'GET /r/8')",
            "isRootSpan",
        ),
        (
            json!({ "spanKinds": ["SPAN_KIND_CLIENT"], "statusCodes": [1] }),
            "kind = 'SPAN_KIND_CLIENT' AND statusCode = 1",
            "1",
        ),
    ];
    SPANS.check_all(&clickhouse, &known, &unknown).await
}

/// No sum has the kinds, names and attributes of spans.
#[tokio::test]
async fn kinds_names_and_attributes_are_counted_in_the_newest_spans_and_the_answer_says_so(
) -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&[SPANS.table]).await?);
    store_spans(&clickhouse).await?;
    let router = router(&clickhouse);
    let all = ("00:00:00", "10:00:00");
    let facets = json!({
        "facetKeys": ["kind", "statusCode", "name", "http.route", "no.such.attribute"],
    });

    let answer = ask(&router, SPANS.counts, all, [&facets, &json!({})]).await?;
    assert_eq!(
        answer["sampledFacets"],
        json!({ "kind": 10_000, "name": 10_000, "http.route": 10_000 })
    );
    let each = |values: &[&str], count: u64| -> Counted {
        values
            .iter()
            .map(|value| (value.to_string(), count))
            .collect()
    };
    assert_eq!(
        counts_of(&answer, "kind"),
        each(&["SPAN_KIND_CLIENT", "SPAN_KIND_SERVER"], 5_000)
    );
    for facet in ["name", "http.route"] {
        let counts = counts_of(&answer, facet);
        assert_eq!(counts.len(), 50, "{facet}: {counts:?}");
        assert!(
            counts.values().all(|count| *count == 200),
            "{facet}: {counts:?}"
        );
    }
    assert_eq!(answer["facets"]["no.such.attribute"], json!([]));
    assert_eq!(
        counts_of(&answer, "statusCode"),
        SPANS.rows_by(&clickhouse, "statusCode", all, "1").await?
    );
    let read = most_rows_read(&clickhouse, "SELECT facet, value").await?;
    assert!((1..ROWS / 2).contains(&read), "reads {read}");

    // What is searched is counted in the newest spans that have it.
    let search = json!({
        "facetKeys": ["name", "http.route"],
        "facetSearchText": { "name": "refund", "http.route": "/r/49" },
    });
    let answer = ask(&router, SPANS.counts, all, [&search, &json!({})]).await?;
    assert_eq!(
        answer["facets"],
        json!({
            "name": [{ "value": "POST /refund", "count": 3 }],
            "http.route": [{ "value": "/r/49", "count": 10_000 }],
        })
    );
    assert_eq!(answer["sampledFacets"], json!({ "http.route": 10_000 }));

    // All spans of two minutes are among the newest ones.
    let two_minutes = ("09:58:00", "10:00:00");
    let answer = ask(&router, SPANS.counts, two_minutes, [&facets, &json!({})]).await?;
    assert_eq!(answer["sampledFacets"], json!({}));
    for (facet, column) in [
        ("kind", "kind"),
        ("name", "name"),
        ("http.route", "attributes['http.route']"),
    ] {
        assert_eq!(
            counts_of(&answer, facet),
            SPANS.rows_by(&clickhouse, column, two_minutes, "1").await?,
            "{facet}"
        );
    }
    Ok(())
}

/// Days that start at another midnight than the reader's hold other numbers.
#[tokio::test]
async fn a_chart_in_a_time_zone_that_is_none_is_refused() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    for path in [
        LOGS.bars,
        SPANS.bars,
        "/telemetry/exceptions/histogram",
        "/telemetry/logs/analytics",
        "/telemetry/traces/analytics",
    ] {
        let asked = json!({
            "startTime": "2026-05-04T00:00:00Z",
            "endTime": "2026-05-14T00:00:00Z",
            "bucketSizeInMinutes": 1440,
            "timezone": "America/Nowhere",
        });
        let headers = owner_headers();
        let (status, answer) =
            send_json(&router, Method::POST, path, &headers, Some(asked)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {answer}");
        let says_why = answer.contains("timezone must be a time zone name");
        assert!(says_why, "{path}: {answer}");
    }
    Ok(())
}

#[tokio::test]
async fn a_count_that_is_not_made_leaves_the_others_and_is_named() -> TestResult {
    let mock = MockClickHouse::start(|statement| {
        let statement = inlined_statement(statement);
        let counted = |rows: &[(u64, &str, u64)]| {
            let rows = rows.iter().map(|(facet, value, count)| {
                json!({ "facet": facet, "value": value, "count": count.to_string() })
            });
            (200, ndjson(&rows.collect::<Vec<Value>>()))
        };
        if statement.contains("'http.route'") {
            let refused = "Code: 158. DB::Exception: Limit for rows. (TOO_MANY_ROWS)";
            (500, refused.to_string())
        } else if statement.contains("'db.system'") {
            let broken = "Code: 47. DB::Exception: Unknown identifier (UNKNOWN_IDENTIFIER)";
            (500, broken.to_string())
        } else if statement.contains("'http.method'") {
            (504, TIMED_OUT.to_string())
        } else if statement.contains("statusCode") {
            counted(&[(0, "2", 4), (1, "true", 3)])
        } else {
            counted(&[(0, "SPAN_KIND_SERVER", 9), (1, "all", 9)])
        }
    })
    .await?;
    let router = mock.router()?;
    let asked = json!({
        "facetKeys": ["http.route", "statusCode", "kind", "db.system", "hasException",
            "http.method"],
    });
    let answer = ask(&router, SPANS.counts, LONG[0], [&asked, &json!({})]).await?;
    assert_eq!(
        answer,
        json!({
            "facets": {
                "http.route": [],
                "statusCode": [{ "value": "2", "count": 4 }],
                "kind": [{ "value": "SPAN_KIND_SERVER", "count": 9 }],
                "db.system": [],
                "hasException": [
                    { "value": "true", "count": 3 },
                    { "value": "false", "count": 0 },
                ],
                "http.method": [],
            },
            "timedOutFacets": ["http.method"],
            // ClickHouse's own words are for the server's log.
            "failedFacets": {
                "db.system": "",
                "http.route": "This query would read more rows than one query may read. Try a \
                               shorter time range or more specific filters.",
            },
            "sampledFacets": {},
        })
    );
    // One statement for the two columns of the sums, one for the kinds, and one for each attribute.
    assert_eq!(mock.request_count(), 5);
    Ok(())
}
