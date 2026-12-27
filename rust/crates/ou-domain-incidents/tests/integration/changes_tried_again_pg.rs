//! A change of who is on call that the database failed to work out (#18235): the job that hands
//! schedules over works it out a minute later, and tells the people of it once.

use crate::archived_policies_pg::{
    archive, hand_over, hear_of_shifts, on_call_in, run, told, NOBODY,
};
use crate::on_call_world::{run_sql, Level, OnCallWorld, TestResult, ADA, BOB, CAT, DAN, PROJECT};
use crate::two_at_once_pg::wait_until;
use chrono::{Duration, Utc};
use ou_domain_incidents::policy_runs::schedule_handoff::HandoffDeps;
use ou_domain_incidents::policy_runs::schedule_roster::run_tell_layer_changes;
use ou_workers::notices_on_their_way;
use serde_json::{json, Value};
use std::future::Future;
use uuid::Uuid;

const LAYERS: &str = "OnCallDutyPolicyScheduleLayer";
const PEOPLE: &str = "OnCallDutyPolicyScheduleLayerUser";
const PAGED: &str = "OnCallDutyPolicyEscalationRuleSchedule";
const OVERRIDE: &str = "OnCallDutyPolicyUserOverride";

/// A world that tells the people of a schedule at once of a change of it.
async fn world() -> TestResult<Option<OnCallWorld>> {
    let Some(w) = OnCallWorld::new().await? else {
        return Ok(None);
    };
    hear_of_shifts(&w, &[BOB, CAT, DAN]).await?;
    w.tell_schedule_changes(&w.workers());
    Ok(Some(w))
}

/// A level that pages whoever is on call in `schedules`.
fn level(schedules: &[Uuid]) -> Level<'_> {
    Level {
        schedules,
        minutes: 5,
        ..Level::default()
    }
}

/// Bob is away until after his turn, and Dan covers for him: on `policy`, or on all of them.
fn dan_covers(policy: Option<Uuid>) -> Value {
    let now = Utc::now();
    json!({
        "projectId": PROJECT,
        "onCallDutyPolicyId": policy,
        "overrideUserId": BOB,
        "routeAlertsToUserId": DAN,
        "startsAt": now - Duration::hours(1),
        "endsAt": now + Duration::days(2),
    })
}

/// What is told as `begun` is on call for `policy` in place of `ended`.
pub(crate) fn in_place_of(policy: &str, begun: &str, ended: &str) -> Vec<(String, String)> {
    let mut both = vec![
        told(begun, &format!("You are now on-call for {policy}")),
        told(ended, &format!("You are no longer on-call for {policy}")),
    ];
    both.sort();
    both
}

/// Makes `change` while the database cannot read `table`. Nobody is told of it then.
async fn change_without<T>(
    w: &OnCallWorld,
    table: &str,
    change: impl Future<Output = TestResult<T>>,
) -> TestResult<T> {
    let before = w.mail.sent().len();
    let rename = |from: String, to: String| {
        run_sql(&w.pool, format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#))
    };
    let away = format!("{table}_away");
    rename(table.to_string(), away.clone()).await?;
    let changed = change.await;
    notices_on_their_way::finish().await;
    rename(away, table.to_string()).await?;
    assert_eq!(w.mail.sent().split_off(before), NOBODY);
    changed
}

/// Whom the next run of the job that hands schedules over tells what. The run after it finds
/// nothing left to tell.
async fn next_run(w: &OnCallWorld, schedule: Uuid) -> TestResult<Vec<(String, String)>> {
    wait_until("the schedule is left due", async || {
        let is_due = sqlx::query_scalar(
            r#"SELECT COALESCE("rosterHandoffAt" <= now(), false)
               FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
        );
        Ok(is_due.bind(schedule).fetch_one(&w.pool).await?)
    })
    .await?;
    let told = hand_over(w, Utc::now()).await?;
    assert_eq!(hand_over(w, Utc::now()).await?, NOBODY);
    Ok(told)
}

#[tokio::test]
async fn an_override_is_told_with_the_next_run() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let nights = w.schedule("Nights", &[BOB, CAT]).await?;
    w.policy_of("Payments", &[level(&[nights])]).await?;
    hand_over(&w, Utc::now()).await?;

    let added = w.create_row(OVERRIDE, dan_covers(None));
    let cover = change_without(&w, LAYERS, added).await?;
    assert_eq!(on_call_in(&w, nights).await?.as_deref(), Some("Bob"));
    assert_eq!(
        next_run(&w, nights).await?,
        in_place_of("Payments", "dan", "bob")
    );
    assert_eq!(on_call_in(&w, nights).await?.as_deref(), Some("Dan"));

    // Not even which schedules it changes can be read.
    change_without(&w, PEOPLE, w.delete(OVERRIDE, cover)).await?;
    assert_eq!(on_call_in(&w, nights).await?.as_deref(), Some("Dan"));
    assert_eq!(
        next_run(&w, nights).await?,
        in_place_of("Payments", "bob", "dan")
    );
    assert_eq!(on_call_in(&w, nights).await?.as_deref(), Some("Bob"));
    Ok(())
}

#[tokio::test]
async fn a_change_of_the_layers_is_told_with_the_next_run() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let nights = w.schedule("Nights", &[BOB, CAT]).await?;
    w.policy_of("Payments", &[level(&[nights])]).await?;
    hand_over(&w, Utc::now()).await?;

    // A script put Cat before Bob, and has written nothing since.
    let swapped = format!(
        r#"UPDATE "{PEOPLE}" SET "order" = 3 - "order";
           UPDATE "OnCallDutyPolicySchedule" SET "rosterRefreshDueAt" = now()"#
    );
    run_sql(&w.pool, swapped).await?;
    let calendars_drawn = async || -> TestResult<i32> {
        let version = sqlx::query_scalar(
            r#"SELECT COALESCE("shiftConfigVersion", 0) FROM "OnCallDutyPolicySchedule""#,
        );
        Ok(version.fetch_one(&w.pool).await?)
    };
    let before = calendars_drawn().await?;
    let job = run(&w, async |deps: &HandoffDeps<'_>| {
        run_tell_layer_changes(deps, Utc::now(), &|| false).await
    });
    change_without(&w, LAYERS, job).await?;
    // The calendars show it at once.
    assert!(calendars_drawn().await? > before);
    assert_eq!(on_call_in(&w, nights).await?.as_deref(), Some("Bob"));
    assert_eq!(
        next_run(&w, nights).await?,
        [
            told("bob", "You are next on-call for Payments"),
            told("bob", "You are no longer on-call for Payments"),
            told("cat", "You are now on-call for Payments"),
        ]
    );
    Ok(())
}

/// What pages a schedule, and a holiday of its layers, change who is on call in it too.
#[tokio::test]
async fn whatever_else_changes_who_is_on_call_is_worked_out_with_the_next_run() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let nights = w.schedule("Nights", &[BOB, CAT]).await?;
    let payments = w.policy_of("Payments", &[level(&[nights])]).await?;
    let old = w.policy_of("Old payments", &[level(&[nights])]).await?;
    let search = w.policy("Search", &[(&[ADA], 5)]).await?;
    w.create_row(OVERRIDE, dan_covers(Some(payments))).await?;
    hand_over(&w, Utc::now()).await?;
    assert_eq!(on_call_in(&w, nights).await?.as_deref(), Some("Bob"));

    // Payments alone pages it from now on, so the schedule has Dan too, as Payments had before: that
    // is no news for the people of Payments (#20889).
    change_without(&w, PAGED, archive(&w, old, true)).await?;
    assert_eq!(next_run(&w, nights).await?, NOBODY);
    assert_eq!(on_call_in(&w, nights).await?.as_deref(), Some("Dan"));

    // Search pages it as well, and Bob is not away for Search.
    let rule: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OnCallDutyPolicyEscalationRule" WHERE "onCallDutyPolicyId" = $1"#,
    )
    .bind(search)
    .fetch_one(&w.pool)
    .await?;
    let paged = json!({
        "projectId": PROJECT,
        "onCallDutyPolicyId": search,
        "onCallDutyPolicyEscalationRuleId": rule,
        "onCallDutyPolicyScheduleId": nights,
    });
    change_without(&w, LAYERS, w.create_row(PAGED, paged)).await?;
    next_run(&w, nights).await?;
    assert_eq!(on_call_in(&w, nights).await?.as_deref(), Some("Bob"));

    // Nobody is on call while its layer is off.
    let office = json!({"projectId": PROJECT, "name": "Office"});
    let calendar = w.create_row("HolidayCalendar", office).await?;
    let off = format!(r#"UPDATE "{LAYERS}" SET "holidayCalendarId" = '{calendar}'"#);
    run_sql(&w.pool, off).await?;
    let today = Utc::now().date_naive();
    let closed = json!({
        "projectId": PROJECT,
        "holidayCalendarId": calendar,
        "name": "Closed",
        "startsOn": today - Duration::days(1),
        "endsOn": today + Duration::days(2),
    });
    change_without(&w, LAYERS, w.create_row("Holiday", closed)).await?;
    next_run(&w, nights).await?;
    assert_eq!(on_call_in(&w, nights).await?, None);
    Ok(())
}

/// Two schedules are due, and every read of the layers of `at_fault` fails: the people of the
/// other one, which the second policy pages, are told all the same.
async fn one_fails(
    w: &OnCallWorld,
    at_fault: Uuid,
    [its_policy, other]: [&str; 2],
    [begun, ended]: [&str; 2],
) -> TestResult {
    let fail = format!(
        r#"ALTER TABLE "{LAYERS}" RENAME TO "{LAYERS}_away";
           CREATE FUNCTION is_readable(schedule uuid) RETURNS boolean
             LANGUAGE plpgsql COST 100000 AS $$
           BEGIN
             IF schedule = '{at_fault}' THEN RAISE EXCEPTION 'the read failed'; END IF;
             RETURN true;
           END $$;
           CREATE VIEW "{LAYERS}" AS SELECT * FROM "{LAYERS}_away"
             WHERE is_readable("onCallDutyPolicyScheduleId");"#
    );
    run_sql(&w.pool, fail).await?;
    assert_eq!(
        hand_over(w, Utc::now()).await?,
        in_place_of(other, begun, ended)
    );
    assert_eq!(hand_over(w, Utc::now()).await?, NOBODY);
    let mend = format!(
        r#"DROP VIEW "{LAYERS}";
           DROP FUNCTION is_readable;
           ALTER TABLE "{LAYERS}_away" RENAME TO "{LAYERS}";"#
    );
    run_sql(&w.pool, mend).await?;
    assert_eq!(
        next_run(w, at_fault).await?,
        in_place_of(its_policy, begun, ended)
    );
    Ok(())
}

#[tokio::test]
async fn a_schedule_that_fails_every_time_keeps_no_other_waiting() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let nights = w.schedule("Nights", &[BOB, CAT]).await?;
    let weekends = w.schedule("Weekends", &[BOB, CAT]).await?;
    w.policy_of("Payments", &[level(&[nights])]).await?;
    w.policy_of("Search", &[level(&[weekends])]).await?;
    hand_over(&w, Utc::now()).await?;

    let added = w.create_row(OVERRIDE, dan_covers(None));
    let cover = change_without(&w, LAYERS, added).await?;
    one_fails(&w, nights, ["Payments", "Search"], ["dan", "bob"]).await?;
    change_without(&w, LAYERS, w.delete(OVERRIDE, cover)).await?;
    one_fails(&w, weekends, ["Search", "Payments"], ["bob", "dan"]).await?;
    Ok(())
}
