//! What is read of one profile, on a real ClickHouse server (`OU_TEST_CLICKHOUSE_URL`; skipped
//! without it unless `OU_TEST_REQUIRE_SERVICES=1`): all of its samples, from the days it ran.
//! Samples are kept by the day, and each day that is opened for a profile takes longer.

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use serde_json::{json, Value};

use crate::common::{ndjson, read_answer, telemetry_row, HeaderCallers, TEST_TENANT_ID};

const DAY: i64 = 24 * 60 * 60;

/// A profile, its times in seconds before now.
struct Profile {
    id: &'static str,
    /// The start and the end that each of its rows names.
    runs: &'static [(i64, i64)],
    /// When its samples were taken.
    samples: &'static [i64],
    /// Samples under its id of a day on which it did not run.
    of_other_days: &'static [i64],
}

const PROFILES: [Profile; 6] = [
    Profile {
        id: "of-ten-seconds",
        runs: &[(3 * DAY, 3 * DAY - 10)],
        // The profiler's clock is not the one of the machine that sends them.
        samples: &[3 * DAY + 500, 3 * DAY, 3 * DAY - 5, 3 * DAY - 500],
        of_other_days: &[9 * DAY, DAY],
    },
    Profile {
        id: "of-two-days",
        runs: &[(6 * DAY, 4 * DAY)],
        samples: &[6 * DAY, 5 * DAY, 4 * DAY],
        of_other_days: &[9 * DAY],
    },
    Profile {
        id: "sent-twice",
        runs: &[(2 * DAY, 2 * DAY - 10), (2 * DAY, 2 * DAY - 10)],
        samples: &[2 * DAY - 1],
        of_other_days: &[4 * DAY],
    },
    Profile {
        id: "two-of-one-id",
        runs: &[(6 * DAY, 6 * DAY - 10), (2 * DAY, 2 * DAY - 10)],
        samples: &[6 * DAY - 1, 2 * DAY - 1],
        of_other_days: &[9 * DAY],
    },
    Profile {
        id: "that-ends-before-its-start",
        runs: &[(3 * DAY - 60, 3 * DAY)],
        samples: &[3 * DAY, 3 * DAY - 60],
        of_other_days: &[9 * DAY],
    },
    // Its own row was lost.
    Profile {
        id: "without-a-row",
        runs: &[],
        samples: &[9 * DAY, 2 * DAY],
        of_other_days: &[],
    },
];

/// The function that the sample `ago` was taken in.
fn function(ago: i64) -> String {
    format!("ran{ago}secondsago")
}

fn profile_row(now: DateTime<Utc>, id: &str, (start, end): (i64, i64), project: &str) -> Value {
    let time = |ago: i64| {
        let at = now - Duration::seconds(ago);
        at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
    };
    let mut row = telemetry_row(now - Duration::seconds(start), json!({}));
    if let Some(row) = row.as_object_mut() {
        row.remove("time");
        row.remove("timeUnixNano");
    }
    for (key, value) in [
        ("projectId", project),
        ("profileId", id),
        ("startTime", &time(start)),
        ("endTime", &time(end)),
        ("profileType", "cpu"),
        ("unit", "nanoseconds"),
    ] {
        row[key] = json!(value);
    }
    row
}

/// The functions that `/telemetry/profiles/{route}` says it found in the profile, by name.
fn functions_in(answer: &str, asked: &Profile) -> Vec<i64> {
    let all = asked.samples.iter().chain(asked.of_other_days);
    all.copied()
        .filter(|ago| answer.contains(&function(*ago)))
        .collect()
}

#[tokio::test]
async fn a_profile_is_read_whole_and_from_the_days_it_ran_alone(
) -> Result<(), Box<dyn std::error::Error>> {
    let tables = ["ProfileItemV3", "ProfileSampleItemV3", "ProfileStackV1"];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let now = Utc::now();
    let mut runs = Vec::new();
    let mut samples = Vec::new();
    for profile in &PROFILES {
        for run in profile.runs {
            runs.push(profile_row(now, profile.id, *run, TEST_TENANT_ID));
        }
        // Another project may have one of the same id.
        let elsewhere = "99999999-9999-4999-8999-999999999999";
        runs.push(profile_row(now, profile.id, (9 * DAY, DAY), elsewhere));
        for ago in profile.samples.iter().chain(profile.of_other_days) {
            let function = function(*ago);
            samples.push(telemetry_row(
                now - Duration::seconds(*ago),
                json!({
                    "profileId": profile.id, "profileType": "cpu", "value": 1,
                    "stacktrace": [format!("{function}@src/app.js:1")],
                    "stacktraceHash": function, "frameTypes": ["v8js"],
                }),
            ));
        }
    }
    for (table, rows) in [("ProfileItemV3", runs), ("ProfileSampleItemV3", samples)] {
        clickhouse
            .insert_json_each_row_bytes(table, ndjson(&rows).as_bytes())
            .await?;
    }

    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse,
        Arc::new(HeaderCallers),
    )));
    for profile in &PROFILES {
        let id = profile.id;
        let pprof = format!("/telemetry/profiles/{id}/pprof");
        for (method, path) in [
            (Method::POST, "/telemetry/profiles/flamegraph"),
            (Method::POST, "/telemetry/profiles/function-list"),
            (Method::GET, pprof.as_str()),
        ] {
            let body = json!({ "profileId": id });
            let (status, answer) = read_answer(&router, (method, path, &body)).await?;
            if path == pprof && profile.runs.is_empty() {
                assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {answer}");
                continue;
            }
            assert_eq!(status, StatusCode::OK, "{path}: {answer}");
            let found = functions_in(&answer, profile);
            assert_eq!(found, profile.samples, "{path} of the profile {id}");
        }
        for ago in profile.samples {
            let body = json!({ "profileId": id, "functionName": function(*ago) });
            let path = "/telemetry/profiles/function-focus";
            let (_, answer) = read_answer(&router, (Method::POST, path, &body)).await?;
            let answer: Value = serde_json::from_str(&answer)?;
            let counted = [&answer["sampleCount"], &answer["windowSampleCount"]];
            assert_eq!(
                counted,
                [&json!(1), &json!(profile.samples.len())],
                "{id}, taken {ago} seconds ago: {answer}"
            );
        }
    }
    Ok(())
}
