//! When a status page's email reports go out, and whether its visitors may subscribe by SMS
//! (#16820): worked out and judged for every page a write reaches.

use super::support::{refusal, TestResult, World};
use chrono::{DateTime, Datelike, Duration, Timelike, Utc};
use ou_db_pg::InteractionProps;
use serde_json::{json, Value};
use uuid::Uuid;

const PAGE: &str = "StatusPage";

const SMS_IS_OFF: &str = "Visitors can't subscribe by SMS while SMS is off in this project. A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels.";

fn page(name: &str) -> Value {
    json!({"name": name, "slug": name})
}

fn every(interval_type: &str, count: u32) -> Value {
    json!({
        "_type": "Recurring",
        "value": {
            "intervalType": interval_type,
            "intervalCount": {"_type": "PositiveNumber", "value": count},
        }
    })
}

fn time_of(page: &Value, column: &str) -> TestResult<DateTime<Utc>> {
    let time = page[column].as_str().ok_or(format!("no {column}"))?;
    Ok(time.parse()?)
}

/// Whether the project sends SMS from now on.
async fn send_sms(world: &World, project: Uuid, on: bool) -> TestResult {
    let props = InteractionProps::root_no_hooks();
    let given = json!({"enableSmsNotifications": on});
    world.update("Project", &[project], given, &props).await?;
    Ok(())
}

/// Whether `page` sends its reports on the default schedule: every month, the first on the
/// next 1st at 09:00.
fn is_on_the_default_schedule(page: &Value) -> TestResult<bool> {
    let first = time_of(page, "reportStartDateTime")?;
    let ahead = first - Utc::now();
    Ok(page["isReportEnabled"] == json!(true)
        && page["reportRecurringInterval"] == every("Month", 1)
        && page["reportPeriodType"] == json!("Previous Calendar Period")
        && time_of(page, "sendNextReportBy")? == first
        && (first.day(), first.hour(), first.minute()) == (1, 9, 0)
        && ahead > Duration::zero()
        && ahead <= Duration::days(32))
}

#[tokio::test]
async fn pages_whose_reports_are_switched_on_together_each_get_their_own_schedule() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let without = world.insert(PAGE, page("without")).await?;
    let with = |name: &str, first: &str, interval: Value| {
        let mut page = page(name);
        page["reportStartDateTime"] = json!(first);
        page["reportRecurringInterval"] = interval;
        page
    };
    let ahead = with("ahead", "2035-01-05T08:00:00.000Z", every("Day", 1));
    let ahead = world.insert(PAGE, ahead).await?;
    let started = with("started", "2026-01-05T08:00:00.000Z", every("Week", 2));
    let started = world.insert(PAGE, started).await?;

    // A workflow's Update Many.
    let switched_on = json!({"isReportEnabled": true});
    let pages = [without, ahead, started];
    let props = InteractionProps::root();
    assert_eq!(world.update(PAGE, &pages, switched_on, &props).await?, 3);

    assert!(is_on_the_default_schedule(
        &world.row(PAGE, without).await?
    )?);
    let ahead = world.row(PAGE, ahead).await?;
    assert_eq!(ahead["isReportEnabled"], json!(true));
    assert_eq!(ahead["reportPeriodType"], json!("Rolling"));
    assert_eq!(ahead["reportRecurringInterval"], every("Day", 1));
    assert_eq!(
        time_of(&ahead, "sendNextReportBy")?,
        time_of(&ahead, "reportStartDateTime")?
    );
    // The first of its times still to come: none for the time its reports were off.
    let started = world.row(PAGE, started).await?;
    let next = time_of(&started, "sendNextReportBy")?;
    let since_first = next - time_of(&started, "reportStartDateTime")?;
    assert_eq!(
        since_first.num_seconds() % Duration::days(14).num_seconds(),
        0
    );
    assert!(next > Utc::now() && next <= Utc::now() + Duration::days(14));
    Ok(())
}

#[tokio::test]
async fn reports_switched_on_get_a_schedule_and_switched_off_keep_it() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let own = world.insert(PAGE, page("own")).await?;

    let switched = |on: bool| json!({"isReportEnabled": on});
    world.update(PAGE, &[own], switched(true), &owner).await?;
    let on = world.row(PAGE, own).await?;
    assert!(is_on_the_default_schedule(&on)?);
    world.update(PAGE, &[own], switched(false), &owner).await?;
    let off = world.row(PAGE, own).await?;
    assert_eq!(off["isReportEnabled"], json!(false));
    for column in [
        "reportStartDateTime",
        "reportRecurringInterval",
        "sendNextReportBy",
    ] {
        assert_eq!(off[column], on[column], "{column}");
    }

    // A page made with its reports on is one the worker sends for, too.
    let mut made = page("made");
    made["isReportEnabled"] = json!(true);
    let made = world.create(PAGE, made, &owner).await?;
    assert!(is_on_the_default_schedule(&world.row(PAGE, made).await?)?);
    let quiet = world.create(PAGE, page("quiet"), &owner).await?;
    let quiet = world.row(PAGE, quiet).await?;
    assert_eq!(quiet["reportStartDateTime"], Value::Null);
    assert_eq!(quiet["sendNextReportBy"], Value::Null);

    // An interval nobody can read back is not kept, whether reports are on or off.
    let fortnight = every("Fortnight", 1);
    let refused = "reportRecurringInterval is not a recurring interval.";
    let given = json!({"reportRecurringInterval": fortnight});
    let given = world.update(PAGE, &[own], given, &owner).await;
    assert!(refusal(given).starts_with(refused));
    let mut unread = page("unread");
    unread["reportRecurringInterval"] = fortnight;
    let given = world.create(PAGE, unread, &owner).await;
    assert!(refusal(given).starts_with(refused));
    Ok(())
}

#[tokio::test]
async fn visitors_subscribe_by_sms_only_where_the_project_of_their_page_sends_sms() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let owner = world.as_owner();
    let other_project = world.add_project("Globex").await?;
    let own = world.insert(PAGE, page("own")).await?;
    let mut other = page("other");
    other["projectId"] = json!(other_project);
    let other = world.insert(PAGE, other).await?;
    let let_them = || json!({"enableSmsSubscribers": true});

    send_sms(&world, world.project, false).await?;
    send_sms(&world, other_project, true).await?;
    let given = world.update(PAGE, &[own], let_them(), &owner).await;
    assert_eq!(refusal(given), SMS_IS_OFF);
    // Every page an update reaches is asked about, and none is written when one may not.
    let root = InteractionProps::root();
    let given = world.update(PAGE, &[other, own], let_them(), &root).await;
    assert_eq!(refusal(given), SMS_IS_OFF);
    let stored = world
        .stored(PAGE, "enableSmsSubscribers", &[own, other])
        .await?;
    assert_eq!(stored, [json!(false), json!(false)]);
    // Taking it away again needs nothing.
    let given = json!({"enableSmsSubscribers": false});
    assert_eq!(world.update(PAGE, &[own], given, &owner).await?, 1);

    send_sms(&world, world.project, true).await?;
    let given = world.update(PAGE, &[other, own], let_them(), &root).await?;
    assert_eq!(given, 2);
    Ok(())
}

#[tokio::test]
async fn a_page_can_be_made_for_sms_subscribers_before_its_project_sends_sms() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    send_sms(&world, world.project, false).await?;
    // Only a change of a page is asked about. Visitors are refused by the project's setting too.
    let mut ready = page("ready");
    ready["enableSmsSubscribers"] = json!(true);
    let ready = world.create(PAGE, ready, &world.as_owner()).await?;
    assert_eq!(
        world.stored(PAGE, "enableSmsSubscribers", &[ready]).await?,
        [json!(true)]
    );
    Ok(())
}
