//! Whether a metric is normal for its hour of the week, judged by its earlier weeks: of the whole
//! project for whoever reads all of it, and of a service of theirs for whoever does not.

use chrono::{DateTime, Duration, Utc};
use serde_json::json;

use crate::harness::{
    insert, iso, lines, mcp, metric_point, seed, TestResult, BILLING, CHECKOUT, PAYMENTS,
    PROJECT_A, PROJECT_B,
};

#[tokio::test]
async fn a_metric_is_judged_by_its_earlier_weeks_at_the_same_hour() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    // Half past an hour that is over.
    let hour = DateTime::<Utc>::from_timestamp((Utc::now().timestamp() / 3600 - 1) * 3600, 0)
        .ok_or("hour")?;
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
