//! Whether a metric is normal for its hour of the week, judged by its earlier weeks: of the whole
//! project for whoever reads all of it, and of a service of theirs for whoever does not.

use std::error::Error;

use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};

use crate::harness::{
    insert, iso, lines, mcp, metric_point, seed, TestResult, BILLING, CHECKOUT, PAYMENTS,
    PROJECT_A, PROJECT_B,
};

/// The start of an hour that is over.
fn hour_that_is_over() -> Result<DateTime<Utc>, &'static str> {
    DateTime::from_timestamp((Utc::now().timestamp() / 3600 - 1) * 3600, 0).ok_or("hour")
}

#[tokio::test]
async fn a_metric_is_judged_by_its_earlier_weeks_at_the_same_hour() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let hour = hour_that_is_over()?;
    let judged = hour + Duration::minutes(30);
    let mut points = Vec::new();
    for week in 1..=2 {
        for minute in 0..30 {
            let at = hour - Duration::weeks(week) + Duration::minutes(minute);
            // Around 100: 99, 100 and 101 in turn.
            let value = 99.0 + (minute % 3) as f64;
            points.push(metric_point(
                PROJECT_A,
                CHECKOUT,
                "cart.size",
                at,
                value,
                json!({}),
            ));
            points.push(metric_point(
                PROJECT_B,
                BILLING,
                "cart.size",
                at,
                5000.0,
                json!({}),
            ));
        }
    }
    for minute in 16..30 {
        let at = hour + Duration::minutes(minute);
        points.push(metric_point(
            PROJECT_A,
            CHECKOUT,
            "cart.size",
            at,
            180.0,
            json!({}),
        ));
        points.push(metric_point(
            PROJECT_A,
            PAYMENTS,
            "declines",
            at,
            3.0,
            json!({}),
        ));
    }
    insert(&client, "MetricItemV3", &points).await?;
    let mcp = mcp(&pool, client, "")?;
    let at = iso(judged);

    let answer = mcp
        .read(
            &mcp.keys.member_a,
            "baseline_anomaly",
            json!({ "metricName": "cart.size", "atTime": at }),
        )
        .await?;
    let said = lines(&answer).join("\n");
    for words in [
        "verdict=ANOMALOUS \u{2014} above the expected range for this hour of week",
        "metricName=cart.size",
        "currentValue=180 (avg over the last 15 min)",
        "(mean 100 \u{b1} 3\u{3c3}, \u{3c3}=0.8",
        // Project A's two weeks of it, and nothing of project B's.
        "baselineSampleCount=60",
        "baselineWindowDays=14",
        "sensitivity=Medium",
    ] {
        assert!(said.contains(words), "no {words:?} in {said}");
    }
    assert_eq!(
        answer["citation"]["label"],
        json!(format!("Expected range of cart.size at {at}"))
    );

    // The week before, at the same hour: as normal as it gets.
    let week_ago = iso(judged - Duration::weeks(1));
    let normal = mcp
        .read(
            &mcp.keys.member_a,
            "baseline_anomaly",
            json!({ "metricName": "cart.size", "atTime": week_ago, "sensitivity": "Low" }),
        )
        .await?;
    // One earlier week alone does not judge it, and is not said to be normal.
    let said = lines(&normal).join("\n");
    assert!(
        said.contains("verdict=insufficient baseline data"),
        "{said}"
    );
    assert!(said.contains("30 earlier sample(s)"), "{said}");
    // Since when there is any: the day of the older of the two weeks.
    let oldest = (hour - Duration::weeks(2)).date_naive();
    assert!(
        said.contains(&format!("total sample(s), oldest day {oldest}.")),
        "{said}"
    );
    assert!(
        said.contains("Do NOT treat this as \"not anomalous\""),
        "{said}"
    );

    let unknown = mcp
        .read(
            &mcp.keys.member_a,
            "baseline_anomaly",
            json!({ "metricName": "declines", "atTime": at }),
        )
        .await?;
    let said = lines(&unknown).join("\n");
    assert!(said.contains("no baseline data"), "{said}");

    // Whoever reads one service's telemetry alone names it, or is told to.
    let scoped = (
        400,
        "Your telemetry access is scoped to specific services, so a project-wide baseline is not available. Pass entityId set to the OneUptime ID of a service you can read (discover them via lookup_context).".to_owned(),
    );
    let storefront = &mcp.keys.storefront_a;
    for arguments in [
        json!({ "metricName": "cart.size", "atTime": at }),
        json!({ "metricName": "declines", "atTime": at, "entityId": PAYMENTS }),
    ] {
        assert_eq!(
            mcp.refusal(storefront, "baseline_anomaly", arguments)
                .await?,
            scoped
        );
    }
    let own = mcp
        .read(
            storefront,
            "baseline_anomaly",
            json!({ "metricName": "cart.size", "atTime": at, "entityId": CHECKOUT }),
        )
        .await?;
    assert!(
        lines(&own)
            .join("\n")
            .contains("verdict=ANOMALOUS \u{2014} above"),
        "{own}"
    );

    for (arguments, why) in [
        (json!({}), "metricName is required. Use lookup_context with type 'metricNames' to discover metric names."),
        (
            json!({ "metricName": "cart.size", "atTime": "noon" }),
            "atTime \"noon\" is not a valid ISO 8601 timestamp (e.g. 2024-01-31T14:00:00Z).",
        ),
        (
            json!({ "metricName": "cart.size", "sensitivity": "Extreme" }),
            "Invalid sensitivity: Extreme. Must be Low, Medium or High.",
        ),
    ] {
        assert_eq!(
            mcp.refusal(&mcp.keys.member_a, "baseline_anomaly", arguments)
                .await?,
            (400, why.to_owned())
        );
    }
    Ok(())
}

/// A histogram says how many requests there were in a minute and how long they took together, or
/// both since its service was started. It is judged by how long one took, however many there were
/// and however many minutes had none. The total of a counter that only grows is not judged at all.
#[tokio::test]
async fn a_histogram_is_judged_by_what_it_measured_and_a_running_total_is_not() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let hour = hour_that_is_over()?;
    let judged = hour + Duration::minutes(30);
    let started = hour - Duration::weeks(4);
    let mut points = Vec::new();
    let mut add = |metric: &str, at, value: f64, columns: Value| {
        let mut point = metric_point(PROJECT_A, CHECKOUT, metric, at, value, json!({}));
        if let (Some(point), Value::Object(columns)) = (point.as_object_mut(), columns) {
            point.extend(columns);
        }
        points.push(point);
    };
    // The payments take sixteen times as long this week as in those before.
    for (name, slower) in [("checkout", 1.0), ("payment", 16.0)] {
        for temporality in ["Delta", "Cumulative"] {
            let (mut count, mut sum) = (0, 0.0);
            for (week, requests, times) in [(2, 10, 1.0), (1, 10, 1.0), (0, 500, slower)] {
                for minute in 0..30 {
                    if temporality == "Delta" {
                        (count, sum) = (0, 0.0);
                    }
                    // A quarter, a half and three quarters of a second in turn.
                    if minute % 2 == 0 {
                        count += requests;
                        sum += f64::from(requests) * times * 0.25 * f64::from(1 + minute % 3);
                    }
                    add(
                        &format!("{name}.duration.{}", temporality.to_lowercase()),
                        hour - Duration::weeks(week) + Duration::minutes(minute.into()),
                        sum,
                        json!({
                            "metricPointType": "Histogram", "aggregationTemporality": temporality,
                            "startTimeUnixNano": started.timestamp_nanos_opt(),
                            "count": count, "sum": sum,
                        }),
                    );
                }
            }
        }
    }
    for (week, orders) in [(2, 100), (1, 200), (0, 300)] {
        for minute in 0..30 {
            add(
                "checkout.orders",
                hour - Duration::weeks(week) + Duration::minutes(minute.into()),
                f64::from(orders + minute),
                json!({
                    "metricPointType": "Sum", "aggregationTemporality": "Cumulative",
                    "isMonotonic": true, "startTimeUnixNano": started.timestamp_nanos_opt(),
                }),
            );
        }
    }
    insert(&client, "MetricItemV3", &points).await?;
    let mcp = mcp(&pool, client, "")?;
    let judge = async |metric: &str, at: DateTime<Utc>| -> Result<String, Box<dyn Error>> {
        let arguments = json!({ "metricName": metric, "atTime": iso(at) });
        let member = &mcp.keys.member_a;
        let answer = mcp.read(member, "baseline_anomaly", arguments).await?;
        Ok(lines(&answer).join("\n"))
    };

    // Of a running total nobody knows what the first minute of an hour measured.
    for (metric, verdict, average, minutes) in [
        ("checkout.duration.delta", "normal", "0.5", 30),
        ("checkout.duration.cumulative", "normal", "0.5", 28),
        (
            "payment.duration.delta",
            "ANOMALOUS \u{2014} above",
            "8",
            30,
        ),
        (
            "payment.duration.cumulative",
            "ANOMALOUS \u{2014} above",
            "8",
            28,
        ),
    ] {
        let said = judge(metric, judged).await?;
        for words in [
            format!("verdict={verdict}"),
            format!("currentValue={average} (avg over the last 15 min)"),
            "baselineMedian=0.5".to_owned(),
            format!("baselineSampleCount={minutes}"),
        ] {
            assert!(said.contains(&words), "no {words:?} of {metric} in {said}");
        }
    }

    // A week ago there was one earlier week alone, and these points are all that tells of it.
    let said = judge("checkout.duration.delta", judged - Duration::weeks(1)).await?;
    for words in [
        "verdict=insufficient baseline data",
        "15 earlier sample(s)",
        "A histogram is judged by its own data points",
    ] {
        assert!(said.contains(words), "no {words:?} in {said}");
    }

    let said = judge("checkout.orders", judged).await?;
    assert!(
        said.contains("verdict=cannot judge \u{2014} the metric is a counter that only grows"),
        "{said}"
    );
    assert!(!said.contains("expectedRange"), "{said}");
    Ok(())
}
