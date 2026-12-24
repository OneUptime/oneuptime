//! The uptime figures of a report: rounded down, with the decimals the page has chosen for each
//! resource and each group.

use super::subscribed::{Subscribed, TestResult};
use super::*;

/// The seconds of the 30 days the report is about.
const MONTH: i64 = 30 * 24 * 60 * 60;

/// What the page's report of `now` says: each row's name and uptime, and the page's average.
async fn figures(
    shop: &Subscribed,
    now: DateTime<Utc>,
) -> TestResult<(Vec<(String, String)>, String)> {
    let mail = shop.deps.mail_service.as_deref().ok_or("no mail service")?;
    let base_url = "https://oneuptime.example.com";
    let report = build_test_status_page_report(
        &shop.pool,
        mail,
        base_url,
        shop.project,
        shop.page,
        "reader@example.com",
        now,
    )
    .await?
    .map_err(|refusal| refusal.message().to_owned())?;
    let report = &report.email.envelope.vars["report"];
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let rows = report["rows"].as_array().ok_or("a report has rows")?;
    let rows = rows
        .iter()
        .map(|row| (text(&row["name"]), text(&row["uptimePercentAsString"])))
        .collect();
    Ok((rows, text(&report["averageUptimePercent"])))
}

#[tokio::test]
async fn a_report_rounds_uptime_down_to_the_decimals_of_each_resource_and_group() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let now = Utc.with_ymd_and_hms(2026, 12, 1, 9, 0, 0);
    let now = now.single().ok_or("a time")?;
    let status = |name: &str, priority: i32| {
        let is_up = priority == 1;
        json!({ "name": name, "color": "#64748b", "priority": priority, "isOperationalState": is_up })
    };
    let up = shop.row("MonitorStatus", status("Up", 1)).await?;
    let down = shop.row("MonitorStatus", status("Down", 2)).await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageDownMonitorStatus" ("statusPageId", "monitorStatusId")
           VALUES ($1, $2)"#,
    )
    .bind(shop.page)
    .bind(down)
    .execute(&shop.pool)
    .await?;
    let core = json!({
        "statusPageId": shop.page, "name": "Core", "order": 1,
        "uptimePercentPrecision": "99.9% (One Decimal)",
    });
    let core = shop.row("StatusPageGroup", core).await?;

    // What each was down for, in seconds. The page's own resource was never measured.
    for (order, (name, group, precision, down_for)) in [
        ("Website", None, Some("99% (No Decimal)"), 100),
        ("Search", None, Some("99.9% (One Decimal)"), 100),
        ("Images", None, None, 100),
        ("Payments", None, Some("99.999% (Three Decimal)"), 100),
        (
            "Archive",
            None,
            Some("99.9% (One Decimal)"),
            MONTH * 14 / 100,
        ),
        ("Orders", Some(core), Some("99.99% (Two Decimal)"), 105_753),
        ("Basket", Some(core), Some("99% (No Decimal)"), 285_100),
    ]
    .into_iter()
    .enumerate()
    {
        let began = now - ChronoDuration::days(40);
        let failed = now - ChronoDuration::days(10);
        let monitor = json!({
            "name": name, "monitorType": "Website", "currentMonitorStatusId": up,
            "firstMeasuredAt": began,
        });
        let monitor = shop.row("Monitor", monitor).await?;
        let recovered = failed + ChronoDuration::seconds(down_for);
        for (status, from, until) in [
            (up, began, Some(failed)),
            (down, failed, Some(recovered)),
            (up, recovered, None),
        ] {
            let entry = json!({
                "monitorId": monitor, "monitorStatusId": status, "startsAt": from,
                "endsAt": until, "isMonitoringOff": false,
            });
            shop.row("MonitorStatusTimeline", entry).await?;
        }
        let resource = json!({
            "statusPageId": shop.page, "monitorId": monitor, "displayName": name,
            "statusPageGroupId": group, "uptimePercentPrecision": precision, "order": order + 2,
        });
        shop.row("StatusPageResource", resource).await?;
    }

    let (rows, average) = figures(&shop, now).await?;
    let rows: Vec<(&str, &str)> = rows.iter().map(|(name, up)| (&**name, &**up)).collect();
    assert_eq!(
        rows,
        [
            ("Checkout", EMPTY_VALUE_MARK),
            ("Website", "99%"),
            ("Search", "99.9%"),
            ("Images", "99.99%"),
            ("Payments", "99.996%"),
            ("Archive", "86%"),
            ("Core", "92.4%"),
            ("Orders", "95.92%"),
            ("Basket", "89%"),
        ]
    );
    assert_eq!(average, "95.69%");

    // The average has two decimals, and is not rounded up to 100% either.
    sqlx::query(
        r#"UPDATE "StatusPageResource" SET "deletedAt" = NOW() WHERE "displayName" <> 'Payments'"#,
    )
    .execute(&shop.pool)
    .await?;
    let (_, average) = figures(&shop, now).await?;
    assert_eq!(average, "99.99%");
    Ok(())
}
