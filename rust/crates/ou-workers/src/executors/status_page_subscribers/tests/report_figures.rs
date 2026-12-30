//! The uptime figures of a report: rounded down, with the decimals the page has chosen for each
//! resource and each group.

use super::subscribed::{Subscribed, TestResult};
use super::*;
use ou_model_hooks::service_hours::testing::{stored, OFFICE};

/// The seconds of the 30 days the report is about.
const MONTH: i64 = 30 * 24 * 60 * 60;

/// What the page's report of `now` says: each row's name and uptime, and the page's average.
async fn figures(
    shop: &Subscribed,
    now: DateTime<Utc>,
) -> TestResult<(Vec<(String, String)>, String)> {
    let mail = shop.deps.mail_service.as_deref().ok_or("no mail service")?;
    let report = build_test_status_page_report(
        &shop.pool,
        mail,
        &shop.deps.page_addresses(),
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

/// An emailed report counts only the incidents the status page shows (#21027): zero when Show
/// Incidents is off, while keeping uptime and downtime; visible incidents when it is on, respecting
/// Only Show Incidents Scoped to This Page.
#[tokio::test]
async fn a_report_counts_only_incidents_the_page_shows() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let up = shop
        .row(
            "MonitorStatus",
            json!({ "name": "Up", "color": "#22c55e", "priority": 1, "isOperationalState": true }),
        )
        .await?;
    let down = shop
        .row(
            "MonitorStatus",
            json!({ "name": "Down", "color": "#ef4444", "priority": 2, "isOperationalState": false }),
        )
        .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageDownMonitorStatus" ("statusPageId", "monitorStatusId")
           VALUES ($1, $2)"#,
    )
    .bind(shop.page)
    .bind(down)
    .execute(&shop.pool)
    .await?;
    let began = now - ChronoDuration::days(10);
    let failed = now - ChronoDuration::hours(2);
    let recovered = now - ChronoDuration::hours(1);
    sqlx::query(r#"UPDATE "Monitor" SET "firstMeasuredAt" = $2 WHERE "_id" = $1"#)
        .bind(shop.monitor)
        .bind(began)
        .execute(&shop.pool)
        .await?;
    for (status, from, until) in [
        (up, began, Some(failed)),
        (down, failed, Some(recovered)),
        (up, recovered, None),
    ] {
        shop.row(
            "MonitorStatusTimeline",
            json!({
                "monitorId": shop.monitor,
                "monitorStatusId": status,
                "startsAt": from,
                "endsAt": until,
                "isMonitoringOff": false,
            }),
        )
        .await?;
    }

    let unscoped = shop
        .incident(json!({ "isVisibleOnStatusPage": true, "createdAt": failed }))
        .await?;
    let scoped = shop
        .incident(json!({
            "isVisibleOnStatusPage": true,
            "isScopedToStatusPages": true,
            "createdAt": recovered,
        }))
        .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId") VALUES ($1, $2)"#,
    )
    .bind(scoped)
    .bind(shop.page)
    .execute(&shop.pool)
    .await?;
    let _ = unscoped;

    let mail = shop.deps.mail_service.as_deref().ok_or("no mail service")?;
    for (show_incidents, only_scoped, expected) in [
        (false, false, 0_i64),
        (false, true, 0_i64),
        (true, false, 2_i64),
        (true, true, 1_i64),
    ] {
        sqlx::query(
            r#"UPDATE "StatusPage"
               SET "showIncidentsOnStatusPage" = $2, "onlyShowScopedIncidents" = $3
               WHERE "_id" = $1"#,
        )
        .bind(shop.page)
        .bind(show_incidents)
        .bind(only_scoped)
        .execute(&shop.pool)
        .await?;
        let built = build_test_status_page_report(
            &shop.pool,
            mail,
            &shop.deps.page_addresses(),
            shop.project,
            shop.page,
            "reader@example.com",
            now,
        )
        .await?
        .map_err(|refusal| refusal.message().to_owned())?;
        let report = &built.email.envelope.vars["report"];
        assert_eq!(
            report["totalIncidents"].as_i64(),
            Some(expected),
            "show={show_incidents}, scoped={only_scoped}"
        );
        let rows = report["rows"].as_array().ok_or("a report has rows")?;
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0]["totalIncidentCount"].as_i64(),
            Some(expected),
            "show={show_incidents}, scoped={only_scoped}"
        );
        assert_ne!(
            rows[0]["uptimePercentAsString"].as_str(),
            Some(EMPTY_VALUE_MARK),
            "uptime stays measured when incidents are hidden"
        );
        let expected_downtime = write_downtime(Some(60), "en");
        assert_eq!(
            report["totalDowntimeInHoursAndMinutes"].as_str(),
            Some(expected_downtime.as_str())
        );
    }

    // Scheduled emailed report with Show Incidents off also sends 0 incidents and keeps downtime.
    sqlx::query(
        r#"UPDATE "StatusPage"
           SET "showIncidentsOnStatusPage" = FALSE,
               "onlyShowScopedIncidents" = FALSE,
               "isReportEnabled" = TRUE,
               "sendNextReportBy" = $2,
               "reportRecurringInterval" = $3,
               "reportTimezone" = 'UTC'
           WHERE "_id" = $1"#,
    )
    .bind(shop.page)
    .bind(now - ChronoDuration::minutes(1))
    .bind(super::next_reports::every("Month", 1))
    .execute(&shop.pool)
    .await?;
    assert_eq!(
        send_status_page_reports(&shop.deps, &JobDeadline::none()).await?,
        1
    );
    let sent = shop.emails.lock().await;
    assert_eq!(sent.len(), 1);
    let html = &sent[0].2;
    let expected_downtime = write_downtime(Some(60), "en");
    assert!(html.contains(&expected_downtime), "{html}");
    let after_incidents = html
        .split_once("Incidents</p>")
        .ok_or("missing Incidents stat label")?
        .1;
    let stat_value = after_incidents
        .split_once("</div>")
        .ok_or("missing stat value end")?
        .0;
    assert!(
        stat_value.ends_with(">0"),
        "scheduled report must count 0 incidents when Show Incidents is off: {stat_value}"
    );
    Ok(())
}

/// A shop measured while it is open, Monday to Friday from 09:00 to 17:00 (#1599). Of an outage only
/// what its customers met counts, so one that ends before it opens costs nothing, and a holiday is
/// no day at all. The email says what its figures are measured over.
#[tokio::test]
async fn a_report_over_service_hours_counts_what_of_an_outage_they_hold() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    // A Tuesday, before the shop opens: its last 30 days have 21 days it was open on.
    let now: DateTime<Utc> = "2026-12-01T09:00:00Z".parse()?;
    let status = |name: &str, priority: i32| {
        let is_up = priority == 1;
        json!({ "name": name, "color": "#64748b", "priority": priority, "isOperationalState": is_up })
    };
    let up = shop.row("MonitorStatus", status("Up", 1)).await?;
    let down = shop.row("MonitorStatus", status("Down", 2)).await?;
    let counts_as_down = json!({ "statusPageId": shop.page, "monitorStatusId": down });
    shop.link("StatusPageDownMonitorStatus", counts_as_down)
        .await?;
    sqlx::query(r#"UPDATE "StatusPageResource" SET "deletedAt" = NOW()"#)
        .execute(&shop.pool)
        .await?;
    let began: DateTime<Utc> = "2026-10-20T00:00:00Z".parse()?;
    for (order, name, failed, recovered) in [
        (
            1,
            "Overnight",
            "2026-11-23T18:00:00Z",
            "2026-11-24T08:00:00Z",
        ),
        (
            2,
            "Into the day",
            "2026-11-23T16:00:00Z",
            "2026-11-24T10:00:00Z",
        ),
    ] {
        let (failed, recovered): (DateTime<Utc>, DateTime<Utc>) =
            (failed.parse()?, recovered.parse()?);
        let monitor = json!({
            "name": name, "monitorType": "Website", "currentMonitorStatusId": up,
            "firstMeasuredAt": began,
        });
        let monitor = shop.row("Monitor", monitor).await?;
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
            "statusPageId": shop.page, "monitorId": monitor, "displayName": name, "order": order,
        });
        shop.row("StatusPageResource", resource).await?;
    }
    let calendar = shop
        .row("HolidayCalendar", json!({ "name": "Holidays" }))
        .await?;
    let holiday = json!({
        "holidayCalendarId": calendar, "name": "Founders' Day", "startsOn": "2026-11-24",
        "endsOn": "2026-11-24",
    });
    shop.row("Holiday", holiday).await?;

    let saturdays = [("Saturday", "10:00", "Saturday", "14:00")];
    for (hours, calendar, days, figures) in [
        (None, None, 30, ["98.05%", "97.5%", "97.78%"]),
        (Some(&OFFICE[..]), None, 30, ["100%", "98.8%", "99.40%"]),
        (
            Some(&OFFICE[..]),
            Some(calendar),
            30,
            ["100%", "99.37%", "99.69%"],
        ),
        // The day before has none of its hours.
        (Some(&saturdays[..]), None, 1, [EMPTY_VALUE_MARK; 3]),
    ] {
        let zone = hours.map(|_| "UTC");
        let hours = match hours {
            Some(windows) => Some(stored("UTC", windows).map_err(|error| error.to_string())?),
            None => None,
        };
        sqlx::query(
            r#"UPDATE "StatusPage" SET "serviceHours" = $2, "serviceHoursTimezone" = $3,
                 "serviceHoursHolidayCalendarId" = $4, "reportDataInDays" = $5
               WHERE "_id" = $1"#,
        )
        .bind(shop.page)
        .bind(&hours)
        .bind(zone)
        .bind(calendar)
        .bind(days)
        .execute(&shop.pool)
        .await?;

        let mail = shop.deps.mail_service.as_deref().ok_or("no mail service")?;
        let built = build_test_status_page_report(
            &shop.pool,
            mail,
            &shop.deps.page_addresses(),
            shop.project,
            shop.page,
            "reader@example.com",
            now,
        )
        .await?
        .map_err(|refusal| refusal.message().to_owned())?;
        let vars = &built.email.envelope.vars;
        let rows = vars["report"]["rows"]
            .as_array()
            .ok_or("a report has rows")?;
        let mut said: Vec<&str> = rows
            .iter()
            .filter_map(|row| row["uptimePercentAsString"].as_str())
            .collect();
        said.extend(vars["report"]["averageUptimePercent"].as_str());
        assert_eq!(said, figures, "{hours:?}, {calendar:?}");

        let html = render_email_template(
            "StatusPageSubscriberReport.hbs",
            &Value::Object(vars.clone()),
        )?;
        for (words, are_said) in [
            ("Measured during service hours (UTC)", hours.is_some()),
            ("Outside service hours", days == 1),
            ("nothing was measured during service hours.", days == 1),
        ] {
            assert_eq!(html.contains(words), are_said, "{words} of {hours:?}");
        }
    }
    Ok(())
}
