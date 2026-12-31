//! An SLO that is measured during service hours (#1599). Its clock stands still while the service
//! is closed: what its monitors do then costs no error budget, and its figures stay as they were
//! at closing. Its release check still reads the last minutes, whatever the hour, and an SLO
//! without service hours counts every hour, as it always did.

use crate::common::TestResult;
use crate::slo_monitored_time_pg::{
    at, hours, tenths, Desk, Monitor, Readings, ANY_MONITOR_DOWN, MONITOR_SECONDS_AVERAGE,
};
use ou_domain_platform::slo_evaluator::evaluate_single_slo;
use ou_model_hooks::service_hours::testing::{stored, Window, OFFICE};
use serde_json::{json, Value};
use uuid::Uuid;

/// Every hour of the week, a day at a time.
const EVERY_HOUR: [Window<'static>; 7] = [
    ("Monday", "00:00", "Tuesday", "00:00"),
    ("Tuesday", "00:00", "Wednesday", "00:00"),
    ("Wednesday", "00:00", "Thursday", "00:00"),
    ("Thursday", "00:00", "Friday", "00:00"),
    ("Friday", "00:00", "Saturday", "00:00"),
    ("Saturday", "00:00", "Sunday", "00:00"),
    ("Sunday", "00:00", "Monday", "00:00"),
];

/// The figures of an SLO after its evaluation at a moment of these tests' year.
async fn evaluated(desk: &Desk, slo: Uuid, now: &str) -> TestResult<Value> {
    evaluate_single_slo(&desk.deps, desk.project, slo, at(now)?).await?;
    let figures = sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
               'status', "sloStatus",
               'sli', "currentSliPercentage"::float8,
               'budget', "errorBudgetTotalSeconds"::float8,
               'left', "errorBudgetRemainingSeconds"::float8,
               'leftPercentage', "errorBudgetRemainingPercentage"::float8,
               'burnRate', "currentBurnRate"::float8
           ) FROM "ServiceLevelObjective" WHERE "_id" = $1"#,
    );
    Ok(figures.bind(slo).fetch_one(&desk.pool).await?)
}

fn figure(figures: &Value, name: &str) -> TestResult<f64> {
    let figure = figures[name].as_f64();
    figure.ok_or_else(|| format!("no {name}: {figures}").into())
}

/// Has `slo` measured in `windows` on the clock of `timezone`, but for the holidays of `calendar`.
async fn measure_in(
    desk: &Desk,
    slo: Uuid,
    (timezone, windows): (&str, &[Window<'_>]),
    calendar: Option<Uuid>,
) -> TestResult {
    let hours = stored(timezone, windows)?;
    sqlx::query(
        r#"UPDATE "ServiceLevelObjective"
           SET "serviceHours" = $2, "serviceHoursTimezone" = $3, "serviceHoursHolidayCalendarId" = $4
           WHERE "_id" = $1"#,
    )
    .bind(slo)
    .bind(hours)
    .bind(timezone)
    .bind(calendar)
    .execute(&desk.pool)
    .await?;
    Ok(())
}

/// A calendar with one holiday, on `day` of these tests' year.
async fn calendar_with(desk: &Desk, day: &str) -> TestResult<Uuid> {
    let calendar = Uuid::new_v4();
    sqlx::query(
        r#"WITH calendar AS (
               INSERT INTO "HolidayCalendar" ("_id", "version", "projectId", "name")
               VALUES ($1, 1, $2, $1::text) RETURNING "_id", "projectId"
           )
           INSERT INTO "Holiday" ("version", "projectId", "holidayCalendarId", "name", "startsOn",
               "endsOn")
           SELECT 1, "projectId", "_id", 'Closed', $3, $3 FROM calendar"#,
    )
    .bind(calendar)
    .bind(desk.project)
    .bind(format!("2046-{day}"))
    .execute(&desk.pool)
    .await?;
    Ok(calendar)
}

/// Down from half past four on Wednesday, half an hour before the office closes, to half past nine
/// on Thursday, half an hour after it opens. It is Thursday noon.
#[tokio::test]
async fn an_outage_costs_what_its_service_hours_saw_of_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, "03-15 12:00").await?;
    let outage = [
        ("Operational", "03-14 00:00", Some("03-14 16:30")),
        ("Offline", "03-14 16:30", Some("03-15 09:30")),
        ("Operational", "03-15 09:30", None),
    ];
    let monitor: Monitor = ("Manual", "03-14 00:00", None, &outage);
    let wednesday_off = calendar_with(&desk, "03-14").await?;
    // The release check reads the last six hours whatever the hour: three and a half of them down.
    let release_check = Some(tenths(100.0 * 2.5 / 6.0));
    let read = |last_day, this_month| Readings {
        status: "Healthy".to_string(),
        evaluation: Some(last_day),
        release_check,
        monthly_report: this_month,
    };

    for mode in [ANY_MONITOR_DOWN, MONITOR_SECONDS_AVERAGE] {
        let slo = desk.slo(mode, &[monitor]).await?;
        let around_the_clock = read((24.0, 17.0), (36.0, 17.0));
        assert_eq!(desk.readings(slo).await?, around_the_clock, "{mode}");

        for (calendar, expected) in [
            (None, read((8.0, 1.0), (11.0, 1.0))),
            // With Wednesday off, Thursday morning is all there is.
            (Some(wednesday_off), read((3.0, 0.5), (3.0, 0.5))),
        ] {
            let slo = desk.slo(mode, &[monitor]).await?;
            measure_in(&desk, slo, ("UTC", &OFFICE), calendar).await?;
            assert_eq!(desk.readings(slo).await?, expected, "{mode}, {calendar:?}");
        }
    }
    Ok(())
}

/// What the report says of each monitor over its months, the worst first: the hours it was
/// measured, and those it was down.
fn by_monitor(report: &Value) -> Vec<(f64, f64)> {
    let of_total = |monitor: &Value, name: &str| monitor["total"][name].as_f64().map(hours);
    let monitors = report["monitors"].as_array().into_iter().flatten();
    monitors
        .filter_map(|monitor| of_total(monitor, "total").zip(of_total(monitor, "bad")))
        .collect()
}

/// Each monitor of the report is measured over the same hours as the SLO: the one that was down at
/// night comes after the one that was down in the afternoon.
#[tokio::test]
async fn each_monitor_of_the_report_is_measured_over_the_service_hours() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, "03-15 12:00").await?;
    let at_night = [
        ("Offline", "03-14 00:00", Some("03-14 08:00")),
        ("Operational", "03-14 08:00", None),
    ];
    let in_the_afternoon = [
        ("Operational", "03-14 00:00", Some("03-14 14:00")),
        ("Offline", "03-14 14:00", Some("03-14 16:00")),
        ("Operational", "03-14 16:00", None),
    ];
    let monitors: [Monitor; 2] = [
        ("Manual", "03-14 00:00", None, &at_night),
        ("Manual", "03-14 00:00", None, &in_the_afternoon),
    ];
    let slo = desk.slo(ANY_MONITOR_DOWN, &monitors).await?;
    let report = desk.ask(slo, "monthly-report?months=1").await?;
    assert_eq!(by_monitor(&report), [(36.0, 8.0), (36.0, 2.0)], "{report}");
    measure_in(&desk, slo, ("UTC", &OFFICE), None).await?;
    let report = desk.ask(slo, "monthly-report?months=1").await?;
    assert_eq!(by_monitor(&report), [(11.0, 2.0), (11.0, 0.0)], "{report}");
    Ok(())
}

/// The month to date says over which hours it is measured, and not whose holidays they leave out.
#[tokio::test]
async fn the_monthly_report_says_which_hours_it_is_of() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, "03-15 12:00").await?;
    let up = [("Operational", "03-14 00:00", None)];
    let monitor: Monitor = ("Manual", "03-14 00:00", None, &up);
    let slo = desk.slo(ANY_MONITOR_DOWN, &[monitor]).await?;
    let report = desk.ask(slo, "monthly-report?months=1").await?;
    assert!(report.get("serviceHours").is_none(), "{report}");

    let holidays = calendar_with(&desk, "03-14").await?;
    let zone = "America/Detroit";
    measure_in(&desk, slo, (zone, &OFFICE), Some(holidays)).await?;
    let report = desk.ask(slo, "monthly-report?months=1").await?;
    assert_eq!(report["serviceHours"], stored(zone, &OFFICE)?);
    assert_eq!(report["serviceHoursTimezone"], json!(zone));
    assert_eq!(report["serviceHoursExceptHolidays"], json!(true));
    assert!(
        !report.to_string().contains(&holidays.to_string()),
        "{report}"
    );
    Ok(())
}

/// The outage of the evening costs nothing, and the budget comes back no sooner either: nothing of
/// the day falls out of the window while the office is closed.
#[tokio::test]
async fn while_the_service_is_closed_its_slo_stays_as_it_was_at_closing() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, "03-15 12:00").await?;
    let outages = [
        ("Operational", "03-14 00:00", Some("03-15 16:10")),
        ("Offline", "03-15 16:10", Some("03-15 16:30")),
        ("Operational", "03-15 16:30", Some("03-15 18:00")),
        ("Offline", "03-15 18:00", Some("03-16 08:00")),
        ("Operational", "03-16 08:00", None),
    ];
    let monitor: Monitor = ("Manual", "03-14 00:00", None, &outages);
    for window_type in ["Rolling", "Calendar Month"] {
        for mode in [ANY_MONITOR_DOWN, MONITOR_SECONDS_AVERAGE] {
            let slo = desk.slo(mode, &[monitor]).await?;
            set_window_type(&desk, slo, window_type).await?;
            measure_in(&desk, slo, ("UTC", &OFFICE), None).await?;

            let at_closing = evaluated(&desk, slo, "03-15 17:00").await?;
            assert_eq!(at_closing["status"], json!("Healthy"));
            // Twenty minutes of the last hour, where the target leaves 90 % of it.
            let burn_rate = figure(&at_closing, "burnRate")?;
            assert_eq!(tenths(burn_rate), tenths(20.0 / 60.0 / 0.9));
            for closed in ["03-15 17:05", "03-15 23:00", "03-16 08:55"] {
                let figures = evaluated(&desk, slo, closed).await?;
                assert_eq!(figures, at_closing, "{window_type}, {mode}, {closed}");
            }

            // Ten minutes into the next day the last hour is still mostly the one before closing.
            let after_opening = evaluated(&desk, slo, "03-16 09:10").await?;
            assert_eq!(after_opening["burnRate"], at_closing["burnRate"]);
            let an_hour_later = evaluated(&desk, slo, "03-16 10:00").await?;
            assert_eq!(figure(&an_hour_later, "burnRate")?, 0.0);
        }
    }
    Ok(())
}

async fn set_window_type(desk: &Desk, slo: Uuid, window_type: &str) -> TestResult {
    sqlx::query(r#"UPDATE "ServiceLevelObjective" SET "windowType" = $2 WHERE "_id" = $1"#)
        .bind(slo)
        .bind(window_type)
        .execute(&desk.pool)
        .await?;
    Ok(())
}

/// The budget of a calendar month is that of its service hours, and a month begins with the first
/// of them: February has 20 days from Monday to Friday, March has 22.
#[tokio::test]
async fn a_month_is_the_service_hours_in_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, "03-15 12:00").await?;
    // Down for the last hour of February, and on into the night.
    let outage = [
        ("Operational", "02-26 00:00", Some("02-28 16:00")),
        ("Offline", "02-28 16:00", Some("02-28 21:00")),
        ("Operational", "02-28 21:00", None),
    ];
    let monitor: Monitor = ("Manual", "02-26 00:00", None, &outage);
    let slo = desk.slo(ANY_MONITOR_DOWN, &[monitor]).await?;
    set_window_type(&desk, slo, "Calendar Month").await?;

    // Around the clock: 28 days of February, and March from its first minute.
    let february = evaluated(&desk, slo, "02-28 23:00").await?;
    assert_eq!(
        hours(figure(&february, "budget")?),
        tenths(28.0 * 24.0 * 0.9)
    );
    let march = evaluated(&desk, slo, "03-01 08:00").await?;
    assert_eq!(hours(figure(&march, "budget")?), tenths(31.0 * 24.0 * 0.9));
    assert_eq!(figure(&march, "sli")?, 100.0);

    let slo = desk.slo(ANY_MONITOR_DOWN, &[monitor]).await?;
    set_window_type(&desk, slo, "Calendar Month").await?;
    measure_in(&desk, slo, ("UTC", &OFFICE), None).await?;
    let february = evaluated(&desk, slo, "02-28 23:00").await?;
    assert_eq!(
        hours(figure(&february, "budget")?),
        tenths(20.0 * 8.0 * 0.9)
    );
    // One hour of the three days that were measured.
    assert_eq!(
        tenths(figure(&february, "sli")?),
        tenths(100.0 * 23.0 / 24.0)
    );
    assert_eq!(evaluated(&desk, slo, "03-01 08:00").await?, february);
    let march = evaluated(&desk, slo, "03-01 10:00").await?;
    assert_eq!(hours(figure(&march, "budget")?), tenths(22.0 * 8.0 * 0.9));
    assert_eq!(figure(&march, "sli")?, 100.0);
    Ok(())
}

/// A shop that opens its account in the evening has nothing to measure until the next morning. It
/// is set up right, so it waits.
#[tokio::test]
async fn an_slo_that_was_only_measured_at_night_waits_for_its_service_hours() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, "03-15 22:00").await?;
    let new = [("Operational", "03-15 18:00", None)];
    let monitor: Monitor = ("Website", "03-15 18:00", Some("03-15 18:00"), &new);
    for mode in [ANY_MONITOR_DOWN, MONITOR_SECONDS_AVERAGE] {
        let slo = desk.slo(mode, &[monitor]).await?;
        measure_in(&desk, slo, ("UTC", &OFFICE), None).await?;
        for closed in ["03-15 22:00", "03-16 08:55"] {
            let figures = evaluated(&desk, slo, closed).await?;
            assert_eq!(figures["status"], json!("Waiting"), "{mode}, {closed}");
            assert_eq!(figures["sli"], Value::Null, "{mode}, {closed}");
        }
        let open = evaluated(&desk, slo, "03-16 10:00").await?;
        assert_eq!(open["status"], json!("Healthy"), "{mode}");
        assert_eq!(hours(figure(&open, "budget")? / 0.9), 1.0, "{mode}");
    }
    let said: Vec<String> = sqlx::query_scalar(
        r#"SELECT COALESCE("moreInformationInMarkdown", '') || "feedInfoInMarkdown"
           FROM "ServiceLevelObjectiveFeed" WHERE "projectId" = $1"#,
    )
    .bind(desk.project)
    .fetch_all(&desk.pool)
    .await?;
    let why = "Nothing has been measured during this SLO's service hours yet";
    assert!(said.iter().any(|item| item.contains(why)), "{said:?}");
    Ok(())
}

/// Service hours that never close count what an SLO without any counts, to the last second.
#[tokio::test]
async fn service_hours_that_never_close_change_no_figure() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let desk = Desk::open(pool, "03-15 12:34").await?;
    let website = [
        ("Operational", "03-13 07:13", Some("03-14 21:17")),
        ("Offline", "03-14 21:17", Some("03-15 01:02")),
        ("Operational", "03-15 01:02", Some("03-15 12:01")),
        ("Offline", "03-15 12:01", None),
    ];
    let api = [
        ("Operational", "03-14 03:33", Some("03-14 23:59")),
        ("Offline", "03-14 23:59", Some("03-15 02:22")),
        ("Operational", "03-15 02:22", None),
    ];
    let monitors: [Monitor; 2] = [
        ("Website", "03-13 07:13", Some("03-13 07:13"), &website),
        ("Manual", "03-14 03:33", None, &api),
    ];
    for window_type in ["Rolling", "Calendar Month"] {
        for mode in [ANY_MONITOR_DOWN, MONITOR_SECONDS_AVERAGE] {
            let without = desk.slo(mode, &monitors).await?;
            let with = desk.slo(mode, &monitors).await?;
            for slo in [without, with] {
                set_window_type(&desk, slo, window_type).await?;
            }
            measure_in(&desk, with, ("Asia/Kathmandu", &EVERY_HOUR), None).await?;
            for now in ["03-15 00:00", "03-15 12:34", "03-16 05:06"] {
                let expected = evaluated(&desk, without, now).await?;
                assert!(expected["sli"].is_number(), "{expected}");
                let figures = evaluated(&desk, with, now).await?;
                assert_eq!(figures, expected, "{window_type}, {mode}, {now}");
            }
            let expected = desk.ask(without, "monthly-report?months=3").await?;
            let report = desk.ask(with, "monthly-report?months=3").await?;
            for part in ["months", "total"] {
                assert_eq!(report[part], expected[part], "{window_type}, {mode}");
            }
            assert_eq!(by_monitor(&expected).len(), monitors.len(), "{expected}");
            assert_eq!(by_monitor(&report), by_monitor(&expected));
        }
    }
    Ok(())
}
