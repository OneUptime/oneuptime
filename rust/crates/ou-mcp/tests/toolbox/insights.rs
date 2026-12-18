//! OneUptime AI's insights - the early warnings its sensors found - as far as the caller may read
//! them: the ones seen lately, the latest first, or one with its evidence.

use chrono::{Duration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::harness::{
    insert_row, iso, lines, mcp, record, seed, TestResult, CHECKOUT, PAYMENTS, PROJECT_A, PROJECT_B,
};

type Made = Result<String, Box<dyn std::error::Error>>;

/// Makes an insight of `project`, titled `title` and last seen `days` ago: its ID.
async fn insight(pool: &PgPool, project: &str, title: &str, days: i64, more: Value) -> Made {
    let seen = iso(Utc::now() - Duration::days(days));
    let mut fields = json!({
        "title": title, "insightType": "ExceptionSpike", "status": "Detected",
        "severity": "High", "fingerprint": title, "detailMarkdown": format!("Evidence of {title}"),
        "firstSeenAt": seen, "lastSeenAt": seen, "occurrenceCount": 3,
    });
    if let (Some(fields), Some(more)) = (fields.as_object_mut(), more.as_object()) {
        fields.extend(more.clone());
    }
    let row = record(project, fields);
    let id = row["_id"].as_str().unwrap_or_default().to_owned();
    insert_row(pool, "AIInsight", row).await?;
    Ok(id)
}

/// What the rows of an answer say of `field`, in order.
fn field<'a>(rows: &'a [String], field: &str) -> Vec<&'a str> {
    rows.iter()
        .filter_map(|row| {
            row.split(" | ")
                .find_map(|part| part.strip_prefix(field)?.strip_prefix('='))
        })
        .collect()
}

#[tokio::test]
async fn the_insights_seen_lately_are_read_the_latest_first() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let spike = insight(
        &pool,
        PROJECT_A,
        "Checkout exceptions spiked",
        1,
        json!({
            "telemetryServiceId": CHECKOUT, "serviceName": "checkout",
            "triageSummaryMarkdown": "A deploy broke the cart.",
        }),
    )
    .await?;
    insight(
        &pool,
        PROJECT_A,
        "Payments latency regressed",
        2,
        json!({
            "telemetryServiceId": PAYMENTS, "serviceName": "payments",
            "status": "ActionRequired", "insightType": "TraceLatencyRegression",
        }),
    )
    .await?;
    let drift = insight(
        &pool,
        PROJECT_A,
        "Queue depth drifted",
        30,
        json!({ "insightType": "MetricDrift", "metricName": "queue.depth" }),
    )
    .await?;
    insight(&pool, PROJECT_B, "Billing exceptions spiked", 1, json!({})).await?;
    let mcp = mcp(&pool, client, "")?;
    let member = &mcp.keys.member_a;

    // The week's, the latest first, without their evidence; another project's are not read.
    let recent = mcp.read(member, "query_ai_insights", json!({})).await?;
    let rows = lines(&recent);
    assert_eq!(
        field(&rows, "title"),
        ["Checkout exceptions spiked", "Payments latency regressed"],
        "{recent}"
    );
    assert_eq!(field(&rows, "id")[0], spike);
    assert_eq!(field(&rows, "serviceName"), ["checkout", "payments"]);
    assert_eq!(field(&rows, "occurrenceCount"), ["3", "3"]);
    assert_eq!(field(&rows, "triageSummary"), ["A deploy broke the cart."]);
    assert!(field(&rows, "detailMarkdown").is_empty(), "{recent}");
    assert_eq!(
        recent["citation"]["label"],
        json!("AI insights, last 7d (2 found)")
    );
    assert!(recent["citation"].get("url").is_none(), "{recent}");

    // Further back, the older one too.
    let longer = mcp
        .read(member, "query_ai_insights", json!({ "lookbackDays": 45 }))
        .await?;
    assert_eq!(
        field(&lines(&longer), "title"),
        [
            "Checkout exceptions spiked",
            "Payments latency regressed",
            "Queue depth drifted"
        ]
    );

    // By status, whatever its case, and by service.
    let asked = mcp
        .read(
            member,
            "query_ai_insights",
            json!({ "status": "actionrequired" }),
        )
        .await?;
    assert_eq!(
        field(&lines(&asked), "title"),
        ["Payments latency regressed"]
    );
    let checkout = mcp
        .read(
            member,
            "query_ai_insights",
            json!({ "serviceId": CHECKOUT }),
        )
        .await?;
    assert_eq!(
        field(&lines(&checkout), "title"),
        ["Checkout exceptions spiked"]
    );

    // One by its id, with its evidence, however long ago it was seen.
    let one = mcp
        .read(member, "query_ai_insights", json!({ "insightId": drift }))
        .await?;
    let rows = lines(&one);
    assert_eq!(field(&rows, "title"), ["Queue depth drifted"], "{one}");
    assert_eq!(
        field(&rows, "detailMarkdown"),
        ["Evidence of Queue depth drifted"]
    );
    assert_eq!(field(&rows, "metricName"), ["queue.depth"]);

    // A page says how many there are.
    let paged = mcp
        .read(
            member,
            "query_ai_insights",
            json!({ "limit": 1, "skip": 1 }),
        )
        .await?;
    assert_eq!(
        lines(&paged)[0],
        "Showing rows 2\u{2013}2 of 2 total. Pass skip to page further."
    );
    assert_eq!(
        field(&lines(&paged), "title"),
        ["Payments latency regressed"]
    );

    // Another project's member reads its own, and none of ours, by id either.
    let theirs = mcp
        .read(&mcp.keys.member_b, "query_ai_insights", json!({}))
        .await?;
    assert_eq!(
        field(&lines(&theirs), "title"),
        ["Billing exceptions spiked"]
    );
    let ours = mcp
        .read(
            &mcp.keys.member_b,
            "query_ai_insights",
            json!({ "insightId": spike }),
        )
        .await?;
    assert!(field(&lines(&ours), "title").is_empty(), "{ours}");

    // A status no insight is in reads nothing, and says which there are, as Node's did.
    let unknown = mcp
        .read(member, "query_ai_insights", json!({ "status": "Open" }))
        .await?;
    assert_eq!(
        unknown["data"],
        json!("Error: status \"Open\" is not a valid AI insight status. Valid statuses: Detected, ActionRequired, FixOpened, Resolved, Dismissed.")
    );

    // Whoever may not read insights reads none.
    assert_eq!(
        mcp.refusal(&mcp.keys.incidents_a, "query_ai_insights", json!({}))
            .await?,
        (
            403,
            "Permission denied for tool: query_ai_insights".to_owned()
        )
    );
    Ok(())
}
