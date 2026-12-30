//! The hours an SLO and a status page are measured in (#1599): what a write may say of them, and
//! what is read of a record to measure in.

use super::support::{refusal, TestResult, World};
use chrono::{DateTime, Utc};
use ou_model_hooks::service_hours::testing::{stored, Window, OFFICE};
use ou_model_hooks::service_hours::{CountedTime, ServiceHours};
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

const SLO: &str = "ServiceLevelObjective";
const PAGE: &str = "StatusPage";

const NO_TIME_ZONE: &str = "Choose the time zone the service hours are in.";

/// A record of `table` with these columns too.
fn record(table: &str, with: Value) -> Value {
    let name = format!("Shop {}", Uuid::new_v4().simple());
    let mut record = json!({ "name": name, "slug": name });
    if table == SLO {
        record["targetPercentage"] = json!(99.9);
    }
    if let (Some(record), Value::Object(with)) = (record.as_object_mut(), with) {
        record.extend(with);
    }
    record
}

fn hours(timezone: &str, windows: &[Window<'_>]) -> TestResult<Value> {
    stored(timezone, windows).map_err(|problem| problem.to_string().into())
}

/// What is read of a record to measure in.
async fn read(world: &World, table: &str, id: Uuid) -> TestResult<Option<ServiceHours>> {
    let sql = format!(
        r#"SELECT "serviceHours", "serviceHoursTimezone", "serviceHoursHolidayCalendarId"
           FROM "{table}" WHERE "_id" = $1"#
    );
    let row = sqlx::query(AssertSqlSafe(sql)).bind(id);
    let row = row.fetch_one(&world.pool).await?;
    Ok(ServiceHours::of_row(&world.pool, &row).await?)
}

/// How many hours from `from` to `to` count.
fn hours_counted(hours: Option<&ServiceHours>, from: &str, to: &str) -> TestResult<f64> {
    let period: (DateTime<Utc>, DateTime<Utc>) = (from.parse()?, to.parse()?);
    let counted = CountedTime::in_period(hours, period).of(period);
    Ok(counted.num_seconds() as f64 / 3600.0)
}

#[tokio::test]
async fn hours_that_never_open_are_refused_as_they_are_saved() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let office = hours("Europe/London", &OFFICE)?;
    for table in [SLO, PAGE] {
        for props in [world.as_owner(), world.as_api_key()] {
            let create = async |with: Value| world.create(table, record(table, with), &props).await;
            for (with, sentence) in [
                (json!({ "serviceHours": office }), NO_TIME_ZONE),
                (
                    json!({ "serviceHours": office, "serviceHoursTimezone": "Mars/Base" }),
                    r#""Mars/Base" is not a time zone. Use an IANA time zone, such as Europe/London or America/New_York."#,
                ),
                (
                    json!({ "serviceHours": hours("UTC", &[])?, "serviceHoursTimezone": "UTC" }),
                    "Choose at least one day for the service hours.",
                ),
            ] {
                assert_eq!(refusal(create(with).await), sentence, "{table}");
            }

            // Around the clock, said in every way a write says it.
            let none =
                json!({ "_type": "RestrictionTimes", "value": { "restrictionType": "None" } });
            for with in [
                json!({}),
                json!({ "serviceHours": null }),
                json!({ "serviceHours": none }),
                json!({ "serviceHoursTimezone": "Europe/London" }),
            ] {
                let id = create(with.clone()).await?;
                assert_eq!(read(&world, table, id).await?, None, "{table}: {with}");
            }

            let with = json!({ "serviceHours": office, "serviceHoursTimezone": "Europe/London" });
            let shop = create(with).await?;
            assert_eq!(
                world.stored(table, "serviceHours", &[shop]).await?,
                std::slice::from_ref(&office)
            );

            // Neither the hours' zone nor their days may be taken from them; the hours may.
            let update = async |data: Value| world.update(table, &[shop], data, &props).await;
            let taken = json!({ "serviceHoursTimezone": null });
            assert_eq!(refusal(update(taken).await), NO_TIME_ZONE, "{table}");
            let emptied = json!({ "serviceHours": hours("Europe/London", &[])? });
            assert_eq!(
                refusal(update(emptied).await),
                "Choose at least one day for the service hours.",
                "{table}"
            );
            assert!(read(&world, table, shop).await?.is_some(), "{table}");
            update(json!({ "serviceHours": null })).await?;
            assert_eq!(read(&world, table, shop).await?, None, "{table}");
        }
    }
    Ok(())
}

/// 09:00 to 17:00 in London is 09:00 to 17:00 in Detroit, on the same days.
#[tokio::test]
async fn another_time_zone_keeps_the_hours_on_its_clock() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let to_detroit = json!({ "serviceHoursTimezone": "America/Detroit" });
    for table in [SLO, PAGE] {
        let mut shops = Vec::new();
        for windows in [&OFFICE[..], &OFFICE[..], &OFFICE[..3]] {
            let with = json!({
                "serviceHours": hours("Europe/London", windows)?,
                "serviceHoursTimezone": "Europe/London",
            });
            shops.push(world.create(table, record(table, with), &owner).await?);
        }
        let moved_apart = world
            .update(table, &shops, to_detroit.clone(), &owner)
            .await;
        assert_eq!(
            refusal(moved_apart),
            "This update gives records with different service hours a new time zone, which keeps the hours of each on its clock. Change the time zone of each on its own, or send serviceHours with it."
        );

        world
            .update(table, &shops[..2], to_detroit.clone(), &owner)
            .await?;
        let in_detroit = hours("America/Detroit", &OFFICE)?;
        let in_london = hours("Europe/London", &OFFICE[..3])?;
        for (id, windows, zone) in [
            (shops[0], &in_detroit, "America/Detroit"),
            (shops[1], &in_detroit, "America/Detroit"),
            (shops[2], &in_london, "Europe/London"),
        ] {
            let read = read(&world, table, id).await?.ok_or("around the clock")?;
            assert_eq!(read.timezone(), zone, "{table}");
            assert_eq!(read.told()["serviceHours"], *windows, "{table}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn the_holidays_of_a_calendar_are_left_out_while_it_has_them() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let calendar = json!({ "name": "Shops in Michigan" });
    let calendar = world.create("HolidayCalendar", calendar, &owner).await?;
    let mut holidays = Vec::new();
    for (name, first, last) in [
        ("Christmas", "2026-12-24", "2026-12-25"),
        ("New Year's Day", "2027-01-01", "2027-01-01"),
    ] {
        let holiday = json!({
            "name": name, "startsOn": first, "endsOn": last, "holidayCalendarId": calendar,
        });
        holidays.push(world.create("Holiday", holiday, &owner).await?);
    }

    // The two weeks from Monday the 21st: ten days of eight hours, three of them holidays.
    let two_weeks = ("2026-12-21T05:00:00Z", "2027-01-04T05:00:00Z");
    let counted = |hours: Option<&ServiceHours>| hours_counted(hours, two_weeks.0, two_weeks.1);
    for table in [SLO, PAGE] {
        let with = json!({
            "serviceHours": hours("America/Detroit", &OFFICE)?,
            "serviceHoursTimezone": "America/Detroit",
            "serviceHoursHolidayCalendarId": calendar,
        });
        let shop = world.create(table, record(table, with), &owner).await?;
        let read_shop = async || read(&world, table, shop).await;
        let hours = read_shop().await?;
        assert_eq!(counted(hours.as_ref())?, 56.0, "{table}");
        assert_eq!(
            hours.ok_or("around the clock")?.told()["serviceHoursExceptHolidays"],
            json!(true)
        );

        // Without a calendar, and with one that is empty, nothing is said of holidays.
        let other = json!({ "name": format!("Empty {}", Uuid::new_v4()) });
        let empty = world.create("HolidayCalendar", other, &owner).await?;
        for picked in [json!(null), json!(empty)] {
            let picked = json!({ "serviceHoursHolidayCalendarId": picked });
            world.update(table, &[shop], picked, &owner).await?;
            let hours = read_shop().await?;
            assert_eq!(counted(hours.as_ref())?, 80.0, "{table}");
            let told = hours.ok_or("around the clock")?.told();
            assert!(!told.contains_key("serviceHoursExceptHolidays"), "{table}");
        }
    }

    // A holiday taken off the calendar counts again, and so do all of a calendar that is gone.
    let with = json!({
        "serviceHours": hours("America/Detroit", &OFFICE)?,
        "serviceHoursTimezone": "America/Detroit",
        "serviceHoursHolidayCalendarId": calendar,
    });
    let shop = world.create(SLO, record(SLO, with), &owner).await?;
    world.delete("Holiday", &holidays[..1], &owner).await?;
    assert_eq!(counted(read(&world, SLO, shop).await?.as_ref())?, 72.0);
    world.delete("HolidayCalendar", &[calendar], &owner).await?;
    assert_eq!(counted(read(&world, SLO, shop).await?.as_ref())?, 80.0);
    Ok(())
}

/// Nobody measures by the holidays of another project.
#[tokio::test]
async fn a_calendar_of_another_project_is_refused() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let other = world.add_project("Other").await?;
    let theirs = json!({ "name": "Theirs", "projectId": other });
    let theirs = world.insert("HolidayCalendar", theirs).await?;
    for table in [SLO, PAGE] {
        let with = json!({
            "serviceHours": hours("UTC", &OFFICE)?,
            "serviceHoursTimezone": "UTC",
            "serviceHoursHolidayCalendarId": theirs,
        });
        let created = world
            .create(table, record(table, with.clone()), &owner)
            .await;
        assert!(created.is_err(), "{table}: {created:?}");
        let own = world
            .create(table, record(table, json!({})), &owner)
            .await?;
        let updated = world.update(table, &[own], with, &owner).await;
        assert!(updated.is_err(), "{table}: {updated:?}");
        assert_eq!(read(&world, table, own).await?, None, "{table}");
    }
    Ok(())
}
