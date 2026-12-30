//! The uptime figures of a status page that an API client reads: rounded down, with the decimals
//! the page has chosen for each resource and each group.

use crate::common;
use crate::common::contents::{iso, new_id, page};
use crate::common::{send_json, TestResult};
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_domain_platform::testing::postgres;
use serde_json::{json, Value};

/// The seconds of the 30 days that are asked for.
const MONTH: i64 = 30 * 24 * 60 * 60;

#[tokio::test]
async fn uptime_is_rounded_down_to_the_decimals_of_each_resource_and_group() -> TestResult {
    postgres(async {
        let (state, store) = common::twin_platform();
        let router = common::router(state);
        let (project, page_id, core) = (new_id(), new_id(), new_id());
        let (up, down) = (new_id(), new_id());
        store
            .seed_status_page(page(&page_id, &project, "Shop status"))
            .await?;
        for (id, name, priority) in [(&up, "Up", 1), (&down, "Down", 2)] {
            let status = json!({
                "_id": id, "projectId": project, "name": name, "color": "#64748b",
                "priority": priority, "isOperationalState": priority == 1,
            });
            store.seed_row("MonitorStatus", status).await?;
        }
        let downtime = json!({ "statusPageId": page_id, "monitorStatusId": down });
        store
            .seed_row("StatusPageDownMonitorStatus", downtime)
            .await?;
        let group = json!({
            "_id": core, "projectId": project, "statusPageId": page_id, "name": "Core", "order": 1,
            "showUptimePercent": true, "uptimePercentPrecision": "99.9% (One Decimal)",
        });
        store.seed_row("StatusPageGroup", group).await?;

        let end = Utc::now().timestamp() - 24 * 60 * 60;
        let end = DateTime::from_timestamp(end, 0).ok_or("a time")?;
        // What each was down for, in seconds.
        for (order, (name, group, precision, down_for)) in [
            ("Website", None, Some("99% (No Decimal)"), 100),
            ("Search", None, Some("99.9% (One Decimal)"), 100),
            ("Images", None, None, 100),
            ("Mail", None, Some("99.99% (Two Decimal)"), 100),
            ("Payments", None, Some("99.999% (Three Decimal)"), 100),
            (
                "Archive",
                None,
                Some("99.9% (One Decimal)"),
                MONTH * 14 / 100,
            ),
            ("Orders", Some(&core), Some("99.99% (Two Decimal)"), 105_753),
            ("Basket", Some(&core), Some("99% (No Decimal)"), 285_100),
        ]
        .into_iter()
        .enumerate()
        {
            let monitor = new_id();
            let began = end - Duration::days(40);
            let failed = end - Duration::days(10);
            let recovered = failed + Duration::seconds(down_for);
            let row = json!({
                "_id": monitor, "projectId": project, "name": name, "monitorType": "Website",
                "currentMonitorStatusId": up, "firstMeasuredAt": iso(began),
            });
            store.seed_row("Monitor", row).await?;
            for (status, from, until) in [
                (&up, began, Some(failed)),
                (&down, failed, Some(recovered)),
                (&up, recovered, None),
            ] {
                let entry = json!({
                    "projectId": project, "monitorId": monitor, "monitorStatusId": status,
                    "startsAt": iso(from), "endsAt": until.map(iso), "isMonitoringOff": false,
                });
                store.seed_row("MonitorStatusTimeline", entry).await?;
            }
            let resource = json!({
                "projectId": project, "statusPageId": page_id, "monitorId": monitor,
                "statusPageGroupId": group, "displayName": name, "order": order + 1,
                "showUptimePercent": true, "uptimePercentPrecision": precision,
            });
            store.seed_row("StatusPageResource", resource).await?;
        }

        let answer = send_json(
            &router,
            Method::POST,
            &format!("/api/status-page/uptime/{page_id}"),
            &[],
            &json!({ "startDate": iso(end - Duration::seconds(MONTH)), "endDate": iso(end) }),
        )
        .await?;
        assert_eq!(answer.status, StatusCode::OK);
        let answer = answer.json()?;
        let figures = |of: &Value| -> Vec<(Value, Value)> {
            let resources = of["statusPageResourceUptimes"].as_array();
            resources
                .into_iter()
                .flatten()
                .map(|one| {
                    (
                        one["statusPageResourceName"].clone(),
                        one["uptimePercent"].clone(),
                    )
                })
                .collect()
        };
        let named = |name: &str, percent: Value| (json!(name), percent);
        assert_eq!(
            figures(&answer),
            [
                named("Website", json!(99)),
                named("Search", json!(99.9)),
                named("Images", json!(99.9)),
                named("Mail", json!(99.99)),
                named("Payments", json!(99.996)),
                named("Archive", json!(86)),
            ]
        );
        let group = &answer["groupUptimes"][0];
        assert_eq!(group["uptimePercent"], json!(92.4));
        assert_eq!(
            figures(group),
            [named("Orders", json!(95.92)), named("Basket", json!(89))]
        );
        Ok(())
    })
    .await
}
