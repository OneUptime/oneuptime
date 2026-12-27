//! A sample of a profile may be stored without the frames of its call stack, which `ProfileStackV1`
//! then holds once for all the samples of that stack (#12728). Every route that reads samples
//! answers the same, to the letter, on a server whose samples came with their frames, as every
//! sample did before, and on one whose samples came without. On a real ClickHouse server
//! (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt as _;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{gzip_decompress_bounded, ClickHouseClient};
use serde_json::{json, Value};
use tower::ServiceExt as _;

use crate::common::{
    ndjson, owner_headers, telemetry_row, HeaderCallers, TEST_SERVICE_ID, TEST_TENANT_ID,
};

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

const TABLES: [&str; 3] = ["ProfileItemV3", "ProfileSampleItemV3", "ProfileStackV1"];

/// The frame of the function that takes the time.
const CHARGE: &str = "charge@src/pay.js:7";

/// The samples of the profile taken 40 minutes ago and of the one taken 5 minutes ago: id, minutes
/// ago, value and frames. The last one was sent with none.
const SAMPLES: [(&str, i64, u64, &[&str]); 7] = [
    ("s1", 40, 30, &["cart@src/shop.js:10", "main@src/app.js:1"]),
    (
        "s2",
        40,
        10,
        &[CHARGE, "cart@src/shop.js:12", "main@src/app.js:1"],
    ),
    ("s3", 5, 15, &["cart@src/shop.js:10", "main@src/app.js:1"]),
    (
        "s4",
        5,
        25,
        &[CHARGE, "cart@src/shop.js:12", "main@src/app.js:1"],
    ),
    ("s5", 5, 5, &["idle@node:loop:3"]),
    (
        "s6",
        5,
        13,
        &[CHARGE, "cart@src/shop.js:14", "main@src/app.js:1"],
    ),
    ("s7", 5, 2, &[]),
];

fn router_of(clickhouse: &ClickHouseClient) -> Router {
    analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse.clone(),
        Arc::new(HeaderCallers),
    )))
}

/// Stores the profiles and their samples, with or without the frames that are stored once.
async fn write_profiles(
    clickhouse: &ClickHouseClient,
    now: DateTime<Utc>,
    with_frames: bool,
) -> TestResult {
    let mut profiles = Vec::new();
    for ago in [40, 5] {
        let at = now - Duration::minutes(ago);
        let time = at.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
        let mut profile = json!({
            "startTime": time, "endTime": time, "profileId": format!("profile-{ago}"),
            "profileType": "cpu", "unit": "nanoseconds", "periodType": "cpu", "period": 10,
            "sampleCount": 3,
        });
        let row = telemetry_row(at, json!({}));
        for key in [
            "_id",
            "projectId",
            "primaryEntityId",
            "retentionDate",
            "createdAt",
        ] {
            profile[key] = row[key].clone();
        }
        profiles.push(profile);
    }
    let mut samples = Vec::new();
    let mut stacks = Vec::new();
    for (id, ago, value, frames) in SAMPLES {
        let hash = frames.join("|");
        let types = vec!["v8js"; frames.len()];
        let kept: &[&str] = if with_frames { frames } else { &[] };
        samples.push(telemetry_row(
            now - Duration::minutes(ago),
            json!({
                "_id": id, "profileId": format!("profile-{ago}"), "profileType": "cpu",
                "traceId": "trace-1", "spanId": id, "value": value, "stacktrace": kept,
                "stacktraceHash": hash, "frameTypes": types, "labels": {"thread": id},
            }),
        ));
        if !frames.is_empty() {
            stacks.push(json!({
                "projectId": TEST_TENANT_ID, "stacktraceHash": hash, "stacktrace": frames,
                "retentionDate": "2099-01-07 00:00:00",
            }));
        }
    }
    for (table, rows) in [
        ("ProfileItemV3", profiles),
        ("ProfileSampleItemV3", samples),
        ("ProfileStackV1", stacks),
    ] {
        clickhouse
            .insert_json_each_row_bytes(table, ndjson(&rows).as_bytes())
            .await?;
    }
    Ok(())
}

/// What `router` answers: an answer as text, a pprof file as what it holds.
async fn ask(
    router: &Router,
    (method, path, body): (Method, &str, &Value),
) -> Result<(StatusCode, String), AnyError> {
    let mut request = Request::builder().method(method).uri(path);
    for (key, value) in owner_headers() {
        request = request.header(key, value);
    }
    let request = request
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let bytes = match path.ends_with("/pprof") && status.is_success() {
        true => gzip_decompress_bounded(&bytes, 1024 * 1024)?,
        false => bytes.to_vec(),
    };
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

#[tokio::test]
async fn every_read_answers_the_same_whether_samples_have_their_frames() -> TestResult {
    let (_one, with_frames) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let (_other, without) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let now = Utc::now();
    write_profiles(&with_frames, now, true).await?;
    write_profiles(&without, now, false).await?;
    let held = without
        .execute("SELECT countIf(notEmpty(stacktrace)) FROM ProfileSampleItemV3")
        .await?;
    assert_eq!(held.trim(), "0");
    let [with_frames, without] = [router_of(&with_frames), router_of(&without)];

    let ago = |minutes| (now - Duration::minutes(minutes)).to_rfc3339();
    let of = |mut asked: Value, more: Value| {
        for (key, value) in more.as_object().into_iter().flatten() {
            asked[key] = value.clone();
        }
        asked
    };
    let last_hour = json!({ "startTime": ago(60), "endTime": ago(0) });
    let two = |[one, other]: [&str; 2]| {
        json!({
            format!("{one}StartTime"): ago(60), format!("{one}EndTime"): ago(20),
            format!("{other}StartTime"): ago(19), format!("{other}EndTime"): ago(0),
        })
    };
    let by_frame = json!({ "stacktrace": { "_type": "Includes", "value": [CHARGE] } });
    let show = json!({ "_id": true, "stacktrace": true, "value": true });
    let by_id = json!({ "_id": "ASC" });
    let chart = json!({
        "query": {}, "startTimestamp": ago(60), "endTimestamp": ago(0), "aggregationType": "Sum",
        "aggregateColumnName": "value", "aggregationTimestampColumnName": "time", "limit": 100,
    });
    let post = Method::POST;
    // What is asked, and what the answer names: a frame, or how much was found by one.
    let reads = [
        // The Profiler.
        (
            post.clone(),
            "/telemetry/profiles/flamegraph",
            last_hour.clone(),
            "charge",
        ),
        (
            post.clone(),
            "/telemetry/profiles/flamegraph",
            json!({ "profileId": "profile-5" }),
            "charge",
        ),
        (
            post.clone(),
            "/telemetry/profiles/flamegraph",
            json!({ "traceId": "trace-1" }),
            "charge",
        ),
        (
            post.clone(),
            "/telemetry/profiles/function-list",
            last_hour.clone(),
            "charge",
        ),
        (
            post.clone(),
            "/telemetry/profiles/service-hot-spots",
            of(
                last_hour.clone(),
                json!({ "serviceIds": [TEST_SERVICE_ID] }),
            ),
            "charge",
        ),
        (
            post.clone(),
            "/telemetry/profiles/function-focus",
            of(last_hour.clone(), json!({ "functionName": "cart" })),
            "charge",
        ),
        (
            post.clone(),
            "/telemetry/profiles/diff-flamegraph",
            two(["baseline", "comparison"]),
            "charge",
        ),
        (
            post.clone(),
            "/telemetry/profiles/function-comparison",
            two(["before", "after"]),
            "charge",
        ),
        (
            post.clone(),
            "/telemetry/profiles/trace-presence",
            json!({ "traceId": "trace-1" }),
            "7",
        ),
        // The preview of a Profiles monitor: a function's share, 48 of 100.
        (
            post.clone(),
            "/telemetry/profiles/monitor-preview",
            json!({ "lastXSecondsOfProfiles": 3600, "functionName": "PAY.js" }),
            "48.0",
        ),
        // The export of a profile.
        (
            Method::GET,
            "/telemetry/profiles/profile-5/pprof",
            Value::Null,
            "charge",
        ),
        // Samples through the API: a list, a page of it, as CSV, and one.
        (
            post.clone(),
            "/profile-sample/get-list",
            json!({ "query": {}, "select": show, "sort": by_id }),
            CHARGE,
        ),
        (
            post.clone(),
            "/profile-sample/get-list?skip=1&limit=1",
            json!({ "query": {}, "select": { "stacktrace": true }, "sort": by_id }),
            CHARGE,
        ),
        (
            post.clone(),
            "/profile-sample/get-list?output-type=csv",
            json!({ "query": {}, "select": show, "sort": by_id }),
            CHARGE,
        ),
        (
            post.clone(),
            "/profile-sample/get-list",
            json!({ "query": {}, "sort": by_id }),
            CHARGE,
        ),
        (
            post.clone(),
            "/profile-sample/s4/get-item",
            json!({ "select": { "stacktrace": true } }),
            CHARGE,
        ),
        // Found, sorted, grouped, counted and added up by frames.
        (
            post.clone(),
            "/profile-sample/get-list",
            json!({ "query": by_frame, "select": { "_id": true }, "sort": by_id }),
            "s6",
        ),
        (
            post.clone(),
            "/profile-sample/get-list?limit=1",
            json!({ "query": {}, "select": { "_id": true }, "sort": { "stacktrace": "DESC" } }),
            "s5",
        ),
        (
            post.clone(),
            "/profile-sample/get-list",
            json!({ "groupBy": { "stacktrace": true }, "sort": { "stacktrace": "ASC" } }),
            CHARGE,
        ),
        (
            post.clone(),
            "/profile-sample/count",
            json!({ "query": by_frame }),
            "3",
        ),
        (
            post.clone(),
            "/profile-sample/aggregate",
            json!({ "aggregateBy": of(chart.clone(), json!({ "query": by_frame })) }),
            "38",
        ),
        (
            post.clone(),
            "/profile-sample/aggregate",
            json!({ "aggregateBy": of(chart, json!({ "groupBy": { "stacktrace": true } })) }),
            CHARGE,
        ),
    ];
    for (method, path, body, named) in reads {
        let mut answers = Vec::new();
        for router in [&with_frames, &without] {
            let (status, answer) = ask(router, (method.clone(), path, &body)).await?;
            assert_eq!(status, StatusCode::OK, "{path} {body}: {answer}");
            // The preview says which minutes it read: those until now.
            let answer = match serde_json::from_str::<Value>(&answer) {
                Ok(mut answer) => {
                    if let Some(fields) = answer.as_object_mut() {
                        fields.retain(|key, _| key != "startTime" && key != "endTime");
                    }
                    answer.to_string()
                }
                Err(_) => answer,
            };
            answers.push(answer);
        }
        assert!(answers[0].contains(named), "{path} {body}: {}", answers[0]);
        assert_eq!(answers[0], answers[1], "{path} {body}");
    }
    Ok(())
}

/// Samples whose frames could not be looked up are not shown as samples without any.
#[tokio::test]
async fn a_read_that_cannot_look_up_frames_is_an_error() -> TestResult {
    let (_one, with_frames) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let (_other, without) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let now = Utc::now();
    write_profiles(&with_frames, now, true).await?;
    write_profiles(&without, now, false).await?;
    let show = json!({ "query": {}, "select": { "stacktrace": true } });
    let reads = [
        (Method::POST, "/profile-sample/get-list", &show),
        (
            Method::POST,
            "/profile-sample/get-list?output-type=csv",
            &show,
        ),
        (Method::POST, "/profile-sample/s4/get-item", &show),
        (
            Method::GET,
            "/telemetry/profiles/profile-5/pprof",
            &Value::Null,
        ),
    ];
    // Where every sample has its frames, nothing is looked up.
    for (client, expected) in [
        (with_frames, StatusCode::OK),
        (without, StatusCode::INTERNAL_SERVER_ERROR),
    ] {
        client.execute("DROP TABLE ProfileStackV1 SYNC").await?;
        let router = router_of(&client);
        for read in reads.clone() {
            let what = format!("{read:?}");
            let (status, answer) = ask(&router, read).await?;
            assert_eq!(status, expected, "{what}: {answer}");
        }
    }
    Ok(())
}
