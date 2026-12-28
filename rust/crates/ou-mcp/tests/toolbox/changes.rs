//! What changed, as one feed: change events, new exceptions, monitors and maintenance, each as far
//! as the caller reads it.

use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::harness::{
    ch_time, insert, insert_row, iso, lines, mcp, record, seed, TestResult, BILLING, CHECKOUT,
    DASHBOARD, PAYMENTS, PROJECT_A, PROJECT_B,
};

/// A change event of `service`, or of no resource, recorded `at`.
pub(crate) fn change(
    project: &str,
    service: Option<&str>,
    at: DateTime<Utc>,
    title: &str,
    attributes: Value,
) -> Value {
    json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project,
        "primaryEntityId": service,
        "time": ch_time(at),
        "eventType": "deployment",
        "title": title,
        "attributes": attributes,
        "attributeKeys": attributes.as_object().map(|a| a.keys().cloned().collect::<Vec<_>>()),
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": ch_time(at),
    })
}

#[tokio::test]
async fn a_projects_changes_come_in_one_feed_the_newest_first() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    // To the second, as every store keeps it.
    let now = DateTime::<Utc>::from_timestamp(Utc::now().timestamp(), 0).ok_or("now")?;
    let ago = |minutes: i64| now - Duration::minutes(minutes);
    let deploy = change(
        PROJECT_A,
        Some(CHECKOUT),
        ago(10),
        "Deploy 2.3.1",
        json!({
            "service.version": "2.3.1",
            "oneuptime.change.previous_version": "2.3.0",
            "vcs.ref.head.revision": "1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d",
            "oneuptime.change.source": "api",
        }),
    );
    let mut events = vec![
        deploy.clone(),
        change(PROJECT_A, Some(PAYMENTS), ago(20), "Deploy 9", json!({})),
        change(PROJECT_B, Some(BILLING), ago(5), "Their deploy", json!({})),
        // Before the window.
        change(PROJECT_A, None, ago(3 * 24 * 60), "Long ago", json!({})),
    ];
    // A cloud account that changes all the time: it may not crowd the deploys out.
    events.extend((0..8).map(|minute| {
        change(
            PROJECT_A,
            None,
            ago(minute),
            &format!("Scaled the workers {minute}"),
            json!({ "cloud.provider": "aws", "cloud.account.id": "123456789012" }),
        )
    }));
    insert(&client, "ChangeEventV1", &events).await?;

    for (project, service, message, minutes) in [
        (PROJECT_A, CHECKOUT, "cart is empty", 30),
        (PROJECT_A, PAYMENTS, "card declined", 40),
        (PROJECT_B, BILLING, "their exception", 30),
    ] {
        insert_row(
            &pool,
            "TelemetryException",
            record(
                project,
                json!({
                    "primaryEntityId": service, "message": message, "exceptionType": "Error",
                    "fingerprint": message, "firstSeenAt": iso(ago(minutes)),
                    "lastSeenAt": iso(ago(1)), "occuranceCount": 7,
                    "firstSeenInRelease": "2.3.1",
                }),
            ),
        )
        .await?;
    }
    let status = record(
        PROJECT_A,
        json!({ "name": "Offline", "color": "#ff0000", "priority": 3 }),
    );
    insert_row(&pool, "MonitorStatus", status.clone()).await?;
    let monitor = record(
        PROJECT_A,
        json!({ "name": "Checkout page", "monitorType": "Website", "currentMonitorStatusId": status["_id"] }),
    );
    insert_row(&pool, "Monitor", monitor.clone()).await?;
    insert_row(
        &pool,
        "MonitorStatusTimeline",
        record(
            PROJECT_A,
            json!({
                "monitorId": monitor["_id"], "monitorStatusId": status["_id"],
                "createdAt": iso(ago(8)),
            }),
        ),
    )
    .await?;
    let state = record(
        PROJECT_A,
        json!({ "name": "Ongoing", "color": "#000000", "order": 1 }),
    );
    insert_row(&pool, "ScheduledMaintenanceState", state.clone()).await?;
    insert_row(
        &pool,
        "ScheduledMaintenance",
        record(
            PROJECT_A,
            json!({
                "title": "Database upgrade", "currentScheduledMaintenanceStateId": state["_id"],
                // Begun before the window, and still on in it.
                "startsAt": iso(ago(2 * 24 * 60)), "endsAt": iso(now + Duration::hours(1)),
            }),
        ),
    )
    .await?;

    let mcp = mcp(&pool, client, "")?;
    let window = |more: Value| {
        let mut arguments = json!({ "startTime": iso(ago(60)), "endTime": iso(now) });
        if let (Some(arguments), Some(more)) = (arguments.as_object_mut(), more.as_object()) {
            arguments.extend(more.clone());
        }
        arguments
    };
    let feed = mcp
        .read(
            &mcp.keys.member_a,
            "recent_changes",
            window(json!({ "limitPerSource": 3 })),
        )
        .await?;
    let rows = lines(&feed);
    // Three of the cloud's, the two deploys, the status change, two exceptions and the maintenance.
    assert_eq!(rows.len(), 9, "{feed}");
    let found = |words: &str| rows.iter().position(|row| row.contains(words));
    assert_eq!(
        rows[found("Deploy 2.3.1").ok_or("the deploy")?],
        format!(
            "at={} | change=deployment | detail=checkout: Deploy 2.3.1 (2.3.0 \u{2192} 2.3.1, commit 1a2b3c4, recorded from the change-events API) | changeId={}",
            iso(ago(10)),
            deploy["_id"].as_str().unwrap_or_default()
        )
    );
    for (words, row) in [
        (
            "Checkout page",
            format!("at={} | change=monitor_status_change | detail=Checkout page \u{2192} Offline", iso(ago(8))),
        ),
        (
            "cart is empty",
            format!("at={} | change=new_exception | detail=Error: cart is empty (x7, first seen in 2.3.1)", iso(ago(30))),
        ),
        (
            "Database upgrade",
            format!("at={} | change=scheduled_maintenance | detail=Database upgrade (Ongoing)", iso(ago(2 * 24 * 60))),
        ),
    ] {
        assert_eq!(rows[found(words).ok_or(words.to_owned())?], row);
    }
    let order: Vec<Option<usize>> = [
        "Scaled the workers 0",
        "Scaled the workers 2",
        "Checkout page",
        "Deploy 2.3.1",
        "Deploy 9",
        "cart is empty",
        "card declined",
        "Database upgrade",
    ]
    .iter()
    .map(|words| found(words))
    .collect();
    assert!(
        order.iter().all(Option::is_some) && order.is_sorted(),
        "{feed}"
    );
    assert_eq!(
        feed["citation"],
        json!({ "label": format!("Changes {} \u{2192} {} (9 events)", iso(ago(60)), iso(now)) })
    );

    // One service's: its deploys and new exceptions, beside every monitor and maintenance.
    let of_checkout = mcp
        .read(
            &mcp.keys.member_a,
            "recent_changes",
            window(json!({ "serviceId": CHECKOUT })),
        )
        .await?;
    let rows = lines(&of_checkout);
    assert_eq!(rows.len(), 4, "{of_checkout}");
    assert!(!rows
        .iter()
        .any(|row| row.contains("payments") || row.contains("Scaled")));
    assert_eq!(
        of_checkout["citation"]["url"],
        json!(format!("{DASHBOARD}/{PROJECT_A}/service/{CHECKOUT}"))
    );
    // One cloud account's.
    let of_account = mcp
        .read(
            &mcp.keys.member_a,
            "recent_changes",
            window(json!({ "cloudAccountId": "123456789012" })),
        )
        .await?;
    assert_eq!(
        lines(&of_account)
            .iter()
            .filter(|row| row.contains("change=deployment"))
            .count(),
        8,
        "{of_account}"
    );

    // It takes a read of the monitors, as its other sources are in their own right.
    assert_eq!(
        mcp.refusal(&mcp.keys.storefront_a, "recent_changes", json!({}))
            .await?,
        (403, "Permission denied for tool: recent_changes".to_owned())
    );
    Ok(())
}
