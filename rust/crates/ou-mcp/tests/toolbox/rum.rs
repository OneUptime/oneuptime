//! The tools that read real user monitoring: which applications there are, and how quickly their
//! pages show, against the time before.

use chrono::{Duration, Utc};
use serde_json::{json, Value};

use crate::harness::{
    insert, insert_row, iso, lines, mcp, metric_point, record, seed, TestResult, DASHBOARD,
    PROJECT_A, PROJECT_B,
};

#[tokio::test]
async fn web_vitals_are_rated_and_compared_with_the_time_before() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let now = Utc::now();
    let mut ids = Vec::new();
    for (project, name, status, seen) in [
        (PROJECT_A, "Shop", "connected", json!(iso(now))),
        (
            PROJECT_A,
            "Admin",
            "disconnected",
            json!(iso(now - Duration::days(1))),
        ),
        (PROJECT_A, "Beta", "disconnected", Value::Null),
        (PROJECT_B, "Theirs", "connected", json!(iso(now))),
    ] {
        let application = record(
            project,
            json!({
                "name": name, "clientType": "browser", "otelCollectorStatus": status,
                "lastSeenAt": seen, "appIdentifier": name,
            }),
        );
        ids.push(application["_id"].as_str().unwrap_or_default().to_owned());
        insert_row(&pool, "RumApplication", application).await?;
    }
    let vital = |application: &str, name: &str, hours: i64, value: f64| {
        let project = match application == ids[3] {
            true => PROJECT_B,
            false => PROJECT_A,
        };
        let at = now - Duration::hours(hours);
        let mut point = metric_point(project, application, name, at, value, json!({}));
        point["primaryEntityType"] = json!("RealUserMonitor");
        point
    };
    insert(
        &client,
        "MetricItemV3",
        &[
            vital(&ids[0], "web_vital.lcp", 2, 2900.0),
            vital(&ids[0], "web_vital.lcp", 3, 3100.0),
            vital(&ids[0], "web_vital.lcp", 30, 2000.0),
            // By another of its names, and only now.
            vital(&ids[0], "web.vitals.inp", 2, 100.0),
            // A page that never moved: a score of zero, which is a figure.
            vital(&ids[0], "web_vital.cls", 2, 0.0),
            vital(&ids[1], "web_vital.ttfb", 2, 9000.0),
            vital(&ids[3], "web_vital.lcp", 2, 9000.0),
        ],
    )
    .await?;
    let mcp = mcp(&pool, client, "")?;
    let member = &mcp.keys.member_a;

    let applications = mcp
        .read(member, "query_rum_applications", json!({}))
        .await?;
    let rows = lines(&applications);
    assert_eq!(rows.len(), 3, "{applications}");
    for (row, words) in rows.iter().zip([
        "name=Admin | clientType=browser | status=No recent traffic",
        "name=Beta | clientType=browser | status=Waiting for data",
        "name=Shop | clientType=browser | status=Receiving data",
    ]) {
        assert!(row.contains(words), "no {words:?} in {row}");
    }

    let vitals = mcp
        .read(
            member,
            "query_rum_web_vitals",
            json!({ "rumApplicationId": ids[0] }),
        )
        .await?;
    let rows = lines(&vitals);
    assert_eq!(
        rows[..3],
        [
            "vital=LCP | metricName=web_vital.lcp | average=3000 | observations=2 | unit=ms | rating=Needs improvement | previousAverage=2000 | previousObservations=1 | changePercent=50",
            "vital=INP | metricName=web.vitals.inp | average=100 | observations=1 | unit=ms | rating=Good",
            "vital=CLS | metricName=web_vital.cls | average=0 | observations=1 | unit=score | rating=Good",
        ],
        "{vitals}"
    );
    assert!(
        rows[4].starts_with("Missing vitals: FCP, TTFB."),
        "{vitals}"
    );
    assert_eq!(
        vitals["citation"]["url"],
        json!(format!("{DASHBOARD}/{PROJECT_A}/rum/{}", ids[0]))
    );
    let one = mcp
        .read(
            member,
            "query_rum_web_vitals",
            json!({ "rumApplicationId": ids[0], "vital": "inp" }),
        )
        .await?;
    assert_eq!(one["rowCount"], json!(1), "{one}");

    for (arguments, why) in [
        (
            json!({}),
            "rumApplicationId is required. Use query_rum_applications to find it.",
        ),
        (
            json!({ "rumApplicationId": "the shop" }),
            "rumApplicationId must be a valid UUID.",
        ),
        (
            json!({ "rumApplicationId": ids[0], "vital": "speed" }),
            "Invalid vital. Use lcp, inp, cls, fcp or ttfb.",
        ),
        // Another project's is not there to read.
        (
            json!({ "rumApplicationId": ids[3] }),
            "The RUM application was not found or is not accessible.",
        ),
    ] {
        assert_eq!(
            mcp.refusal(member, "query_rum_web_vitals", arguments)
                .await?,
            (400, why.to_owned())
        );
    }
    // The vitals are of the application and of its metrics: whoever reads the metrics alone is
    // not shown them.
    assert_eq!(
        mcp.refusal(
            &mcp.keys.storefront_a,
            "query_rum_web_vitals",
            json!({ "rumApplicationId": ids[0] })
        )
        .await?,
        (
            403,
            "Permission denied for tool: query_rum_web_vitals".to_owned()
        )
    );
    Ok(())
}
