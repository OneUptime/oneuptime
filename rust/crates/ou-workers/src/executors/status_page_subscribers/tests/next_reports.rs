//! When a page's next report goes out: counted from the page's first report, by the job that sends
//! one as by the write that saves the page. One job sends the reports of every project's pages:
//! what ends one of them on a panic holds up none of the others.

use super::subscribed::{Subscribed, TestResult};
use super::*;
use crate::test_helpers::PANICS;
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy};
use ou_model_hooks::resource_defaults::StatusPageHooks;

/// An interval as a page keeps it.
pub(super) fn every(unit: &str, count: i64) -> Value {
    json!({
        "_type": "Recurring",
        "value": {
            "intervalType": unit,
            "intervalCount": { "_type": "PositiveNumber", "value": count },
        },
    })
}

/// A time in UTC, to the minute.
fn time(text: &str) -> TestResult<DateTime<Utc>> {
    Ok(NaiveDateTime::parse_from_str(text, "%F %R")?.and_utc())
}

/// Each line of `reports` holds a page's first report, the one that was due and is sent, the time
/// it is sent at, and the next one.
fn check(interval: Value, zone: &str, reports: &str) -> TestResult {
    for report in reports.lines().skip(1) {
        let times: Vec<DateTime<Utc>> = report
            .split(" | ")
            .map(|text| time(text.trim()))
            .collect::<TestResult<_>>()?;
        let [first, due, now, expected] = times[..] else {
            return Err(report.into());
        };
        let next = next_report_date(Some(first), Some(&interval), Some(zone), due, now);
        assert_eq!(next, expected, "{report}");
    }
    Ok(())
}

#[test]
fn the_next_report_is_counted_from_the_first_one() -> TestResult {
    // A short month does not move the day of the reports after it.
    check(
        every("Month", 1),
        "UTC",
        "
        2026-08-31 09:00 | 2026-11-30 09:00 | 2026-12-01 00:00 | 2026-12-31 09:00
        2026-01-31 09:00 | 2026-02-28 09:00 | 2026-03-01 00:00 | 2026-03-31 09:00
        2026-01-31 09:00 | 2026-01-31 09:00 | 2026-01-31 09:00 | 2026-02-28 09:00
        2026-08-30 09:00 | 2026-11-30 09:00 | 2026-11-30 09:01 | 2026-12-30 09:00
        2026-10-05 13:00 | 2026-12-05 13:00 | 2026-12-05 13:01 | 2027-01-05 13:00",
    )?;
    // One that an earlier version moved to the 28th stands for the one of the 31st.
    check(
        every("Month", 1),
        "UTC",
        "
        2026-01-31 09:00 | 2026-03-28 09:00 | 2026-03-28 09:01 | 2026-04-30 09:00
        2026-01-31 09:00 | 2026-04-28 09:00 | 2026-05-02 00:00 | 2026-05-31 09:00",
    )?;
    // Those of the months a server was off are not sent one after the other.
    check(
        every("Month", 1),
        "UTC",
        "
        2026-01-31 09:00 | 2026-02-28 09:00 | 2026-06-10 00:00 | 2026-06-30 09:00",
    )?;
    check(
        every("Year", 1),
        "UTC",
        "
        2024-02-29 09:00 | 2027-02-28 09:00 | 2027-02-28 09:01 | 2028-02-29 09:00",
    )?;
    check(
        every("Week", 3),
        "UTC",
        "
        2026-01-05 09:00 | 2026-01-26 09:00 | 2026-01-26 09:01 | 2026-02-16 09:00",
    )?;
    // 09:00 in New York stays 09:00 when its clocks change, and the day is New York's: 20:00 on
    // October 31 is November 1 in UTC.
    check(
        every("Month", 1),
        "America/New_York",
        "
        2026-01-31 14:00 | 2026-02-28 14:00 | 2026-03-01 00:00 | 2026-03-31 13:00
        2026-11-01 00:00 | 2026-12-01 01:00 | 2026-12-01 01:01 | 2027-01-01 01:00",
    )?;

    // A page that names no first report is counted from the one that was due.
    let due = time("2026-11-30 09:00")?;
    let interval = every("Month", 1);
    let next = next_report_date(None, Some(&interval), None, due, due);
    assert_eq!(next, time("2026-12-30 09:00")?);
    Ok(())
}

/// When the page says its next report goes out.
async fn next_report(shop: &Subscribed, page: Uuid) -> TestResult<DateTime<Utc>> {
    let sql = r#"SELECT "sendNextReportBy" FROM "StatusPage" WHERE "_id" = $1"#;
    Ok(sqlx::query_scalar(sql)
        .bind(page)
        .fetch_one(&shop.pool)
        .await?)
}

/// Saves the page's first report again, as its settings do.
async fn save(shop: &Subscribed, page: Uuid, first: DateTime<Utc>) -> TestResult {
    let mut hooks = PgHookRegistry::new();
    hooks.register("StatusPage", Arc::new(StatusPageHooks::default()))?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(shop.pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let change = Map::from_iter([("reportStartDateTime".to_string(), json!(first))]);
    let changed = service
        .update_by(
            find_table("StatusPage").ok_or("no table")?,
            UpdateBy::by_id(page, change, InteractionProps::root()),
        )
        .await?;
    assert_eq!(changed, 1);
    Ok(())
}

#[tokio::test]
async fn sending_a_report_and_saving_the_page_give_the_same_next_report() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let mut pages = Vec::new();
    for (first, due, zone) in [
        ("2025-08-31 09:00", "2025-11-30 09:00", "UTC"),
        ("2025-08-30 09:00", "2025-11-30 09:00", "UTC"),
        ("2025-10-05 13:00", "2025-12-05 13:00", "UTC"),
        ("2025-01-31 09:00", "2025-02-28 09:00", "UTC"),
        ("2025-01-31 14:00", "2025-02-28 14:00", "America/New_York"),
    ] {
        let page = json!({
            "name": format!("From {first}, {zone}"),
            "isReportEnabled": true,
            "reportStartDateTime": time(first)?,
            "reportRecurringInterval": every("Month", 1),
            "reportTimezone": zone,
            "sendNextReportBy": time(due)?,
        });
        let page = shop.row("StatusPage", page).await?;
        pages.push((page, time(first)?, zone.parse::<Tz>()?));
    }

    let sent = send_status_page_reports(&shop.deps, &JobDeadline::none()).await?;
    assert_eq!(sent, pages.len() as u64);
    for (page, first, zone) in pages {
        let after_report = next_report(&shop, page).await?;
        assert!(after_report > Utc::now(), "{first}: {after_report}");
        let on = after_report.with_timezone(&zone);
        let last_day = days_in_month(on.year(), on.month());
        let day = first.with_timezone(&zone).day().min(last_day);
        assert_eq!(on.day(), day, "{first}: {after_report}");

        save(&shop, page, first).await?;
        assert_eq!(next_report(&shop, page).await?, after_report, "{first}");
    }
    Ok(())
}

/// The report of another project's page was due at 23:00 in New York, and is next on the last day a
/// date can hold.
#[tokio::test]
async fn a_report_that_ends_on_a_panic_holds_up_no_other_project() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let new_york: Tz = "America/New_York".parse()?;
    let day = Utc::now().with_timezone(&new_york).date_naive() - ChronoDuration::days(1);
    let late = NaiveTime::from_hms_opt(23, 0, 0).ok_or("no such time")?;
    let first = new_york.moment_of(day.and_time(late));
    let other = shop.neighbour().await?.with_webhooks("", 0).await?;
    let reader = json!({ "subscriberEmail": PANICS });
    other.subscriber(reader, true).await?;
    let days_left = (NaiveDate::MAX - day).num_days();
    for (page, interval) in [
        (shop.page, every("Day", 1)),
        (other.page, every("Day", days_left)),
    ] {
        sqlx::query(
            r#"UPDATE "StatusPage"
               SET "isReportEnabled" = TRUE, "reportStartDateTime" = $2, "sendNextReportBy" = $2,
                   "reportRecurringInterval" = $3, "reportTimezone" = 'America/New_York'
               WHERE "_id" = $1"#,
        )
        .bind(page)
        .bind(first)
        .bind(interval)
        .execute(&shop.pool)
        .await?;
    }

    // The run says what ended it, and has sent the others.
    let ran = send_status_page_reports(&shop.deps, &JobDeadline::none()).await;
    let said = ran.err().ok_or("nothing failed")?.to_string();
    assert!(said.contains("no such sum"), "{said}");
    let report = ("reader@example.com", "[Report] Shop status");
    let report = (report.0.to_owned(), report.1.to_owned());
    assert_eq!(shop.emailed().await, [report]);
    let next = next_report(&shop, shop.page).await?;
    assert!(
        next > Utc::now() && next < first + ChronoDuration::days(3),
        "{next}"
    );
    // It is due no more before the calendar ends.
    assert_eq!(next_report(&shop, other.page).await?, ou_tz::latest());
    Ok(())
}
