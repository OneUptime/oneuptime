//! What a policy's run says while it waits to page, and when it ends without having paged
//! (#17414). The Dashboard knows these lines by their words, and tells them in the reader's
//! language with the moment in the reader's own time.

use crate::on_call_world::{
    run_sql, without_links, Kind, Level, OnCallWorld, Severity, TestResult, ADA, BOB, PROJECT,
};
use chrono::{DateTime, Duration, DurationRound, Timelike, Utc};
use ou_domain_incidents::schedule_math::{
    DailyRestriction, HolidayDates, RestrictionTimes, RestrictionType, WallClockTime,
};
use ou_domain_incidents::state::{
    HolidayCalendarRecord, OnCallRuleKind, OnCallRuleRecord, OnCallRuleWhenToPage,
};
use ou_tz::Tz;
use serde_json::json;
use uuid::Uuid;

/// So many hours from now, on a full minute.
fn in_hours(hours: i64) -> TestResult<DateTime<Utc>> {
    Ok((Utc::now() + Duration::hours(hours)).duration_trunc(Duration::minutes(1))?)
}

/// `at` on Tokyo's clock, which is never changed.
fn in_tokyo(at: DateTime<Utc>) -> TestResult<DateTime<Tz>> {
    Ok(at.with_timezone(&"Asia/Tokyo".parse::<Tz>()?))
}

/// How a run says that it waits for `what` until `at`, less than a week away.
fn waiting_for(what: &str, at: DateTime<Utc>) -> TestResult<String> {
    let moment = in_tokyo(at)?.format("%a %H:%M (Asia/Tokyo)");
    Ok(format!("Waiting for {what}. Paging starts {moment}."))
}

/// A schedule with Ada on call for four hours a day from `begins`, and nobody meant to be on
/// call the rest of the day.
async fn on_call_from(w: &OnCallWorld, name: &str, begins: DateTime<Utc>) -> TestResult<Uuid> {
    let schedule = w.schedule(name, &[ADA]).await?;
    let hours = json!({"_type": "RestrictionTimes", "value": {
        "restictionType": "Daily",
        "dayRestrictionTimes": {"startTime": begins, "endTime": begins + Duration::hours(4)},
        "weeklyRestrictionTimes": [],
    }});
    run_sql(
        &w.pool,
        format!(
            r#"UPDATE "OnCallDutyPolicySchedule"
               SET "timezone" = 'Asia/Tokyo', "coversOnlyActiveHours" = true
               WHERE "_id" = '{schedule}';
               UPDATE "OnCallDutyPolicyScheduleLayer" SET "restrictionTimes" = '{hours}'
               WHERE "onCallDutyPolicyScheduleId" = '{schedule}'"#
        ),
    )
    .await?;
    Ok(schedule)
}

/// The status and the message of the record's one run, and what the record's feed says of the
/// policy.
async fn said(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
) -> TestResult<(String, String, Vec<String>)> {
    w.settle().await;
    let mut runs = w.runs(kind, record).await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = runs.remove(0);
    let entries = w.feed(kind, record).await?;
    let told = entries
        .iter()
        .map(|entry| without_links(entry))
        .filter(|entry| entry.starts_with("On-call policy "))
        .collect();
    Ok((run.status, run.message, told))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_found_nobody_on_call_says_when_it_goes_out_and_waits_until_then() -> TestResult
{
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let begins = in_hours(3)?;
    let schedules = [
        on_call_from(&w, "Nights", in_hours(9)?).await?,
        on_call_from(&w, "Days", begins).await?,
    ];
    let level = Level {
        schedules: &schedules,
        ..Level::default()
    };
    let policy = w.policy_of("Payments", &[level]).await?;
    let waits = waiting_for("on-call hours", begins)?;
    let nobody_in = |schedule: &str| {
        format!(
            "On-call policy **Payments** paged nobody at **Level 1 of 1**: nobody was on call in schedule **{schedule}**.\n\nSkipped because no active users are found in this schedule."
        )
    };
    let told = vec![
        "On-call policy **Payments** started paging.".to_string(),
        nobody_in("Nights"),
        nobody_in("Days"),
        "On-call policy **Payments** paged nobody at **Level 1 of 1**.".to_string(),
        format!(
            "On-call policy **Payments** found nobody on call: schedule **Days** is in its off hours. {waits}"
        ),
    ];
    for kind in [Kind::Incident, Kind::Alert] {
        for severity in [Severity::Low, Severity::Critical] {
            w.on_call_rule(kind, "At once", "Right Away", severity, &[policy])
                .await?;
        }
        let record = w.open(kind, Severity::Low, &[]).await?;
        w.run_job(0).await?;
        let waiting = ("Waiting".to_string(), waits.clone(), told.clone());
        assert_eq!(said(&w, kind, record).await?, waiting);
        // It starts again from its first level, and is on none until then.
        let on_level: (Option<Uuid>, Option<i32>) = sqlx::query_as(
            r#"SELECT "lastExecutedEscalationRuleId", "lastExecutedEscalationRuleOrder"
               FROM "OnCallDutyPolicyExecutionLog" ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .fetch_one(&w.pool)
        .await?;
        assert_eq!(on_level, (None, None));

        // Whatever changes about the record, nobody is on call yet.
        let raised = json!({ kind.severity_column(): kind.severity(Severity::Critical) });
        w.change(kind.table(), record, raised).await?;
        w.run_job(1).await?;
        assert_eq!(said(&w, kind, record).await?, waiting);
        assert!(w.people_notified(kind, record).await?.is_empty());

        w.run_job_at(begins).await?;
        let (_, _, told_since) = said(&w, kind, record).await?;
        assert_eq!(w.people_notified(kind, record).await?, ["Ada"]);
        // It begins once more, which stands at the moment it was due, and waits no longer.
        let (before, since) = told_since.split_at(told.len());
        assert_eq!(before, told);
        let begun = since.iter().filter(|entry| **entry == told[0]);
        assert_eq!(begun.count(), 1, "{since:?}");
        assert!(!since.contains(&told[4]), "{since:?}");
    }
    Ok(())
}

/// The first level's schedule is in its off hours, the levels after it are a team without
/// anybody, and the database fails each time the run reaches one of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pass_cut_short_waits_for_the_on_call_hours_of_the_levels_before() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let begins = in_hours(3)?;
    let schedules = [on_call_from(&w, "Days", begins).await?];
    let teams = [w.team("Nobody", &[]).await?];
    let levels = [
        Level {
            schedules: &schedules,
            ..Level::default()
        },
        Level {
            teams: &teams,
            ..Level::default()
        },
        Level {
            teams: &teams,
            ..Level::default()
        },
    ];
    let policy = w.policy_of("Payments", &levels).await?;
    run_sql(
        &w.pool,
        r#"CREATE SEQUENCE moves;
           CREATE FUNCTION refuse_every_other() RETURNS trigger LANGUAGE plpgsql AS
           $$ BEGIN
               IF nextval('moves') % 2 = 1 THEN
                   RAISE EXCEPTION 'the connection was lost';
               END IF;
               RETURN NEW;
           END $$;
           CREATE TRIGGER refuse_every_other BEFORE UPDATE ON "OnCallDutyPolicyExecutionLog"
           FOR EACH ROW WHEN (OLD."lastExecutedEscalationRuleOrder" > 0
                              AND NEW."lastExecutedEscalationRuleOrder"
                                  > OLD."lastExecutedEscalationRuleOrder")
           EXECUTE FUNCTION refuse_every_other()"#
            .to_string(),
    )
    .await?;
    let incident = w
        .open(Kind::Incident, Severity::Critical, &[policy])
        .await?;
    let (status, ..) = said(&w, Kind::Incident, incident).await?;
    assert_eq!(status, "Executing");

    for minutes in [1, 4, 10, 16] {
        let at = Utc::now() + Duration::minutes(minutes);
        w.run_job_whatever_is_under_way(at, &|| false).await?;
    }
    let (status, message, _) = said(&w, Kind::Incident, incident).await?;
    assert_eq!(status, "Waiting", "{message}");
    assert_eq!(message, waiting_for("on-call hours", begins)?);
    Ok(())
}

/// The rule `rule`, which pages `policy` every day in the hours `from` to `to` on `clock`.
fn rule_for_hours(
    kind: OnCallRuleKind,
    rule: Uuid,
    policy: Uuid,
    (from, to): (WallClockTime, WallClockTime),
    clock: &str,
) -> OnCallRuleRecord {
    OnCallRuleRecord {
        id: rule.to_string(),
        project_id: PROJECT.to_string(),
        kind,
        name: "Low".to_string(),
        is_enabled: true,
        when_to_page: OnCallRuleWhenToPage::WorkingHours,
        working_hours: Some(RestrictionTimes {
            restriction_type: RestrictionType::Daily,
            day_restriction_times: Some(DailyRestriction {
                start_time: from,
                end_time: to,
            }),
            weekly_restriction_times: Vec::new(),
        }),
        working_hours_timezone: Some(clock.to_string()),
        working_hours_holiday_calendar_id: None,
        ai_hold_time_in_minutes: None,
        on_call_duty_policy_ids: vec![policy.to_string()],
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_held_for_working_hours_says_when_it_goes_out_on_the_clock_of_its_rule() -> TestResult
{
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let begins = in_hours(3)?;
    let ends = begins + Duration::hours(4);
    let clock = |at: DateTime<Tz>| WallClockTime::new(at.hour(), at.minute(), 0);
    for (kind, rules) in [
        (Kind::Incident, OnCallRuleKind::Incident),
        (Kind::Alert, OnCallRuleKind::Alert),
    ] {
        let rule = w
            .on_call_rule(kind, "Low", "Working Hours", Severity::Low, &[policy])
            .await?;
        let hours = (clock(in_tokyo(begins)?), clock(in_tokyo(ends)?));
        w.store
            .upsert_on_call_rule(rule_for_hours(rules, rule, policy, hours, "Asia/Tokyo"))
            .await?;
        let record = w.open(kind, Severity::Low, &[]).await?;
        w.run_job(0).await?;
        let waits = waiting_for("working hours", begins)?;
        let told = vec![format!(
            "On-call policy **Payments** is not paging yet. {waits}"
        )];
        assert_eq!(
            said(&w, kind, record).await?,
            ("Waiting".to_string(), waits, told)
        );
        assert!(w.people_notified(kind, record).await?.is_empty());

        w.run_job_at(begins).await?;
        w.settle().await;
        assert_eq!(w.people_notified(kind, record).await?, ["Ada"]);
    }
    Ok(())
}

/// Working hours begin on the next day that is no holiday of the rule's calendar. Hours that never
/// begin hold nothing (#14086): a page that waits for them would be lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_waits_past_a_holiday_and_not_for_hours_that_never_begin() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let rule = w
        .on_call_rule(
            Kind::Incident,
            "Low",
            "Working Hours",
            Severity::Low,
            &[policy],
        )
        .await?;
    // A clock that is never changed, on which it is before ten in the morning.
    let now = Utc::now();
    let clock = match now.hour() {
        1..=9 => "UTC",
        10..=15 => "America/Phoenix",
        _ => "Asia/Tokyo",
    };
    let zone: Tz = clock.parse()?;
    let today = now.with_timezone(&zone).date_naive();
    let holidays = Uuid::new_v4().to_string();
    w.store
        .upsert_holiday_calendar(HolidayCalendarRecord {
            id: holidays.clone(),
            project_id: PROJECT.to_string(),
            name: "Holidays".to_string(),
            calendar_url: None,
            calendar_host: None,
            holidays: vec![HolidayDates::new(
                Some("Day Off".to_string()),
                today.to_string(),
                today.to_string(),
            )],
            last_read_at: None,
            last_read_attempt_at: None,
            last_read_error: None,
            last_read_http_status: None,
            next_read_at: None,
        })
        .await?;

    for ((from, to), calendar, begins) in [
        ((11, 15), None, Some(today)),
        ((11, 15), Some(holidays), today.succ_opt()),
        ((9, 9), None, None),
    ] {
        let hours = (WallClockTime::new(from, 0, 0), WallClockTime::new(to, 0, 0));
        w.store
            .upsert_on_call_rule(OnCallRuleRecord {
                working_hours_holiday_calendar_id: calendar,
                ..rule_for_hours(OnCallRuleKind::Incident, rule, policy, hours, clock)
            })
            .await?;
        let incident = w.open(Kind::Incident, Severity::Low, &[]).await?;
        w.run_job(0).await?;
        let Some(day) = begins else {
            let paged = w.wait_for_people(Kind::Incident, incident, 1).await?;
            assert_eq!(paged, ["Ada"]);
            continue;
        };
        let waits: (String, Option<DateTime<Utc>>) = sqlx::query_as(
            r#"SELECT "status", "pagingStartsAt" FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredByIncidentId" = $1"#,
        )
        .bind(incident)
        .fetch_one(&w.pool)
        .await?;
        let eleven = day
            .and_hms_opt(11, 0, 0)
            .and_then(|at| at.and_local_timezone(zone).single())
            .map(|at| at.to_utc());
        assert_eq!(waits, ("Waiting".to_string(), eleven));
        assert!(w
            .people_notified(Kind::Incident, incident)
            .await?
            .is_empty());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_of_an_archived_policy_says_that_it_paged_no_one_or_stopped() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 5), (&[BOB], 5)]).await?;
    let waiting = w.open(Kind::Incident, Severity::Critical, &[]).await?;
    w.hold(Kind::Incident, waiting, policy).await?;
    let paging = w
        .open(Kind::Incident, Severity::Critical, &[policy])
        .await?;
    w.settle().await;
    run_sql(
        &w.pool,
        format!(r#"UPDATE "OnCallDutyPolicy" SET "isArchived" = true WHERE "_id" = '{policy}'"#),
    )
    .await?;
    w.run_job(6).await?;

    for (record, status, message, notified) in [
        (
            waiting,
            "Error",
            "Not executed: this on-call policy is archived, so it paged no one. Unarchive it to use it again.",
            &[][..],
        ),
        (
            paging,
            "Execution Completed",
            "Execution stopped because the on-call policy was archived. The remaining escalation rules were not run.",
            &["Ada"][..],
        ),
    ] {
        let (ended, says, _) = said(&w, Kind::Incident, record).await?;
        assert_eq!((ended.as_str(), says.as_str()), (status, message));
        assert_eq!(w.people_notified(Kind::Incident, record).await?, notified);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_policy_without_escalation_rules_ends_in_an_error_that_says_so() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy_of("Payments", &[]).await?;
    let says = "No Escalation Rules in Policy. Please add escalation rules to this policy.";
    for kind in [Kind::Incident, Kind::Alert] {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        let told = vec![
            "On-call policy **Payments** started paging.".to_string(),
            format!("On-call policy **Payments** stopped with an error.\n\n{says}"),
        ];
        assert_eq!(
            said(&w, kind, record).await?,
            ("Error".to_string(), says.to_string(), told)
        );
    }
    Ok(())
}
