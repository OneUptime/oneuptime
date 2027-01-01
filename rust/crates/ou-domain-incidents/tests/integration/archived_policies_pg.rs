//! Nobody is on call for an archived policy, which pages nobody (#18149): its people are told of no
//! shift and no team for it, nothing names it among what they are on call for, and their on-call
//! time for it ends. All of it starts again as the policy is put back in service.

use crate::joined_and_left_pg::Teams;
use crate::on_call_world::{
    run_sql, Level, OnCallWorld, TestResult, ADA, BOB, CAT, DAN, EVE, FAY, PROJECT, TEAM,
};
use axum::http::Method;
use chrono::{DateTime, Duration, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_domain_incidents::policy_runs::chat_people::PolicyChannels;
use ou_domain_incidents::policy_runs::schedule_handoff::{
    HandoffDeps, EVENT_NEXT_ON_CALL_ROSTER, EVENT_NO_LONGER_ON_CALL_ROSTER, EVENT_ON_CALL_ROSTER,
};
use ou_domain_incidents::policy_runs::schedule_roster::run_refresh_handoff_time;
use ou_domain_incidents::policy_runs::shift_materializer::attached_policies;
use ou_domain_incidents::state::DomainError;
use ou_workers::notices_on_their_way;
use ou_workers::user_notifications::UserNotificationService;
use serde_json::{json, Value};
use uuid::Uuid;

pub(crate) const NOBODY: [(String, String); 0] = [];
const NONE: [&str; 0] = [];

/// What ends the on-call time that servers before this one left open, once, as they are updated.
const END_TIME_LEFT_OPEN: &str =
    include_str!("../../../ou-db-pg/migrations/1809357715000-EndOnCallTimeOfArchivedPolicies.sql");

/// Archives `policy`, or puts it back in service.
pub(crate) async fn archive(w: &OnCallWorld, policy: Uuid, is_archived: bool) -> TestResult {
    w.change(
        "OnCallDutyPolicy",
        policy,
        json!({ "isArchived": is_archived }),
    )
    .await
}

/// Has each of `people` emailed at once when a shift of theirs begins, comes next or ends.
pub(crate) async fn hear_of_shifts(w: &OnCallWorld, people: &[Uuid]) -> TestResult {
    w.hear_of_policies(people).await?;
    for person in people {
        let settings = format!(
            r#"INSERT INTO "UserNotificationSetting" ("version", "projectId", "userId", "eventType", "alertByEmail")
               VALUES (1, '{PROJECT}', '{person}', '{EVENT_ON_CALL_ROSTER}', true),
                      (1, '{PROJECT}', '{person}', '{EVENT_NEXT_ON_CALL_ROSTER}', true),
                      (1, '{PROJECT}', '{person}', '{EVENT_NO_LONGER_ON_CALL_ROSTER}', true)"#
        );
        run_sql(&w.pool, settings).await?;
    }
    Ok(())
}

pub(crate) fn told(person: &str, subject: &str) -> (String, String) {
    (person.to_string(), subject.to_string())
}

/// Runs a job that tells people of their shifts. Whom it emailed what.
pub(crate) async fn run(
    w: &OnCallWorld,
    job: impl AsyncFn(&HandoffDeps<'_>) -> Result<u64, DomainError>,
) -> TestResult<Vec<(String, String)>> {
    let before = w.mail.sent().len();
    let workers = w.workers();
    let handoff = HandoffDeps {
        pool: &w.pool,
        oncall_store: w.store.as_ref(),
        notifications: &UserNotificationService::from_executor_deps(&workers),
        public_base_url: &workers.public_base_url(),
        locks: &Semaphore::in_process(),
        channels: &PolicyChannels::from_executor_deps(&workers),
        user_groups: None,
    };
    job(&handoff).await?;
    notices_on_their_way::finish().await;
    let mut sent = w.mail.sent().split_off(before);
    sent.sort();
    Ok(sent)
}

/// Runs the job that hands schedules over, at `now`. Whom it emailed what.
pub(crate) async fn hand_over(
    w: &OnCallWorld,
    now: DateTime<Utc>,
) -> TestResult<Vec<(String, String)>> {
    run(w, async |deps: &HandoffDeps<'_>| {
        run_refresh_handoff_time(deps, now, &|| false).await
    })
    .await
}

/// Whose on-call time runs, for which policy and through what.
pub(crate) async fn on_call_time(w: &OnCallWorld) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT policy."name" || ': ' || split_part(person."name", ' ', 1) || ' '
                  || COALESCE('in ' || team."name", 'on ' || schedule."name", 'by name') AS "time"
           FROM "OnCallDutyPolicyTimeLog" log
           JOIN "OnCallDutyPolicy" policy ON policy."_id" = log."onCallDutyPolicyId"
           JOIN "User" person ON person."_id" = log."userId"
           LEFT JOIN "Team" team ON team."_id" = log."teamId"
           LEFT JOIN "OnCallDutyPolicySchedule" schedule
             ON schedule."_id" = log."onCallDutyPolicyScheduleId"
           WHERE log."projectId" = policy."projectId"
             AND log."endsAt" IS NULL AND log."deletedAt" IS NULL
           ORDER BY "time""#,
    )
    .fetch_all(&w.pool)
    .await?)
}

/// The first name of whoever is on call in `schedule`, as its hand-offs keep it.
pub(crate) async fn on_call_in(w: &OnCallWorld, schedule: Uuid) -> TestResult<Option<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT (SELECT split_part("name", ' ', 1) FROM "User" WHERE "_id" = "currentUserIdOnRoster")
           FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(schedule)
    .fetch_one(&w.pool)
    .await?)
}

/// The texts at `field` of each of `rows`, sorted, each once.
fn named<'a>(rows: impl Iterator<Item = &'a Value>, field: &str) -> Vec<String> {
    let mut names: Vec<String> = rows
        .filter_map(|row| row.pointer(field).and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The policies that `person` is on call for, as the header and My On-Call Policies name them.
pub(crate) async fn on_call_for(w: &OnCallWorld, person: Uuid) -> TestResult<Vec<String>> {
    let path = "/on-call-duty-policy/current-on-duty-escalation-policies";
    let answer = w.request(person, Method::GET, path).await?;
    let rules = ["User", "Team", "Schedule"].map(|by| &answer[format!("escalationRulesBy{by}")]);
    let rules = rules.into_iter().filter_map(Value::as_array).flatten();
    Ok(named(rules, "/onCallDutyPolicy/name"))
}

/// Whom Readiness says a policy of the project can page.
async fn in_readiness(w: &OnCallWorld) -> TestResult<Vec<String>> {
    let answer = w
        .request(ADA, Method::GET, "/on-call-readiness/project")
        .await?;
    let people = answer["users"].as_array().ok_or("a list of people")?;
    Ok(named(people.iter(), "/userName"))
}

#[tokio::test]
async fn a_shift_is_told_for_the_policies_in_service_alone() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    hear_of_shifts(&w, &[BOB, CAT, DAN]).await?;
    let nights = w.schedule("Nights", &[BOB, CAT, DAN]).await?;
    let level = Level {
        schedules: &[nights],
        minutes: 5,
        ..Level::default()
    };
    let payments = w.policy_of("Payments", &[level]).await?;
    let old = w.policy_of("Old payments", &[level]).await?;
    archive(&w, old, true).await?;

    let tomorrow = Utc::now() + Duration::days(1);
    assert_eq!(
        hand_over(&w, tomorrow).await?,
        [
            told("bob", "You are no longer on-call for Payments"),
            told("cat", "You are now on-call for Payments"),
            told("dan", "You are next on-call for Payments"),
        ]
    );
    let in_feeds: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "onCallDutyPolicyId" FROM "OnCallDutyPolicyFeed"
           WHERE "onCallDutyPolicyFeedEventType" = 'RosterHandoff'"#,
    )
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(in_feeds, [payments]);

    // The reminder of a shift, and the calendars, name these.
    for (is_archived, expected) in [
        (true, &["Payments"][..]),
        (false, &["Old payments", "Payments"]),
    ] {
        archive(&w, old, is_archived).await?;
        let policies = attached_policies(&w.pool, nights).await?;
        let names: Vec<String> = policies.into_iter().map(|it| it.policy_name).collect();
        assert_eq!(names, expected);
    }
    Ok(())
}

#[tokio::test]
async fn nothing_names_an_archived_policy_among_what_somebody_is_on_call_for() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let team = w.team("Backend", &[CAT]).await?;
    let nights = w.schedule("Nights", &[DAN]).await?;
    w.policy("Payments", &[(&[ADA, BOB], 5)]).await?;
    let everybody = Level {
        people: &[BOB],
        teams: &[team],
        schedules: &[nights],
        minutes: 5,
        ..Level::default()
    };
    let old = w.policy_of("Old payments", &[everybody]).await?;

    for is_archived in [false, true, false] {
        archive(&w, old, is_archived).await?;
        let of_bob = on_call_for(&w, BOB).await?;
        if is_archived {
            assert_eq!(of_bob, ["Payments"]);
            assert_eq!(on_call_for(&w, CAT).await?, NONE);
            assert_eq!(on_call_for(&w, DAN).await?, NONE);
            assert_eq!(in_readiness(&w).await?, ["Ada Lovelace", "Bob Kahn"]);
        } else {
            assert_eq!(of_bob, ["Old payments", "Payments"]);
            assert_eq!(on_call_for(&w, CAT).await?, ["Old payments"]);
            assert_eq!(on_call_for(&w, DAN).await?, ["Old payments"]);
            let everybody = ["Ada Lovelace", "Bob Kahn", "Cat Stevens", "Dan Rather"];
            assert_eq!(in_readiness(&w).await?, everybody);
        }
    }
    Ok(())
}

#[tokio::test]
async fn whoever_joins_or_leaves_a_team_hears_of_the_policies_in_service_alone() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    w.hear_of_policies(&[CAT, EVE]).await?;
    let teams = Teams::of(&w)?;
    let backend = w.team("Backend", &[]).await?;
    let level = Level {
        people: &[EVE],
        teams: &[backend],
        minutes: 5,
        ..Level::default()
    };
    w.policy_of("Payments", &[level]).await?;
    let old = w.policy_of("Old payments", &[level]).await?;
    archive(&w, old, true).await?;

    let membership = teams.add(backend, CAT, true).await?;
    let added = "You have been added to the on-call policy Payments for team Backend";
    assert_eq!(w.told_of_policies().await?, [told("cat", added)]);
    teams.delete("TeamMember", membership).await?;
    let removed = "You have been removed from the on-call policy Payments for team Backend";
    assert_eq!(w.told_of_policies().await?, [told("cat", removed)]);

    // Eve joins the project, and both policies name her.
    teams.add(TEAM, EVE, true).await?;
    let named = "You have been added to the on-call policy Payments";
    assert_eq!(w.told_of_policies().await?, [told("eve", named)]);
    Ok(())
}

#[tokio::test]
async fn on_call_time_ends_as_a_policy_is_archived_and_starts_as_it_is_put_back() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let teams = Teams::of(&w)?;
    // Eve was invited and has not answered yet.
    w.add_to_team(TEAM, EVE, false).await?;
    let backend = w.team("Backend", &[ADA]).await?;
    let nights = w.schedule("Nights", &[BOB, CAT]).await?;
    let weekends = w.schedule("Weekends", &[CAT, DAN]).await?;
    let level = Level {
        people: &[ADA, EVE],
        teams: &[backend],
        schedules: &[nights],
        next_in: &[weekends],
        minutes: 5,
    };
    let payments = w.policy_of("Payments", &[level]).await?;
    let only_nights = Level {
        schedules: &[nights],
        minutes: 5,
        ..Level::default()
    };
    w.policy_of("Search", &[only_nights]).await?;
    hand_over(&w, Utc::now()).await?;
    assert_eq!(
        on_call_time(&w).await?,
        ["Payments: Bob on Nights", "Search: Bob on Nights"]
    );

    archive(&w, payments, true).await?;
    assert_eq!(on_call_time(&w).await?, ["Search: Bob on Nights"]);

    // It does not start while the policy is archived: not with the next shift, not for whoever is
    // added to a rule or to a team.
    let tomorrow = Utc::now() + Duration::days(1);
    w.away(BOB, Some(CAT), tomorrow).await?;
    run_sql(
        &w.pool,
        r#"UPDATE "OnCallDutyPolicySchedule" SET "rosterHandoffAt" = now()"#.to_string(),
    )
    .await?;
    hand_over(&w, Utc::now()).await?;
    let rule: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OnCallDutyPolicyEscalationRule" WHERE "onCallDutyPolicyId" = $1"#,
    )
    .bind(payments)
    .fetch_one(&w.pool)
    .await?;
    let dan = json!({
        "projectId": PROJECT,
        "onCallDutyPolicyId": payments,
        "onCallDutyPolicyEscalationRuleId": rule,
        "userId": DAN,
    });
    w.create_row("OnCallDutyPolicyEscalationRuleUser", dan)
        .await?;
    teams.add(backend, FAY, true).await?;
    assert_eq!(on_call_time(&w).await?, ["Search: Cat on Nights"]);

    // Everybody whom it pages from now on is on call for it again; whoever is next in a rotation is
    // not. Saved once more, it starts nothing twice.
    for _ in 0..2 {
        archive(&w, payments, false).await?;
        assert_eq!(
            on_call_time(&w).await?,
            [
                "Payments: Ada by name",
                "Payments: Ada in Backend",
                "Payments: Cat on Nights",
                "Payments: Dan by name",
                "Payments: Fay in Backend",
                "Search: Cat on Nights",
            ]
        );
    }
    archive(&w, payments, true).await?;
    assert_eq!(on_call_time(&w).await?, ["Search: Cat on Nights"]);
    Ok(())
}

/// What another project has open says nothing of this one's time, whatever it names.
#[tokio::test]
async fn on_call_time_starts_whatever_another_project_has_open() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let other = Uuid::new_v4();
    run_sql(
        &w.pool,
        format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ('{other}', 1, 'Other', 'other')"#
        ),
    )
    .await?;
    let nights = w.schedule("Nights", &[BOB]).await?;
    let level = Level {
        people: &[ADA],
        schedules: &[nights],
        minutes: 5,
        ..Level::default()
    };
    let payments = w.policy_of("Payments", &[level]).await?;
    let same_time_elsewhere = format!(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog" ("version", "projectId", "onCallDutyPolicyId",
               "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId", "userId", "startsAt")
           SELECT 1, '{other}', '{payments}', rule."_id", time."schedule", time."person", now()
           FROM "OnCallDutyPolicyEscalationRule" rule,
                (VALUES (NULL::uuid, '{ADA}'::uuid), ('{nights}', '{BOB}'))
                    AS time("schedule", "person")
           WHERE rule."onCallDutyPolicyId" = '{payments}'"#
    );

    run_sql(&w.pool, same_time_elsewhere.clone()).await?;
    hand_over(&w, Utc::now()).await?;
    assert_eq!(on_call_time(&w).await?, ["Payments: Bob on Nights"]);

    archive(&w, payments, true).await?;
    assert_eq!(on_call_time(&w).await?, NONE);
    run_sql(&w.pool, same_time_elsewhere).await?;
    archive(&w, payments, false).await?;
    assert_eq!(
        on_call_time(&w).await?,
        ["Payments: Ada by name", "Payments: Bob on Nights"]
    );
    Ok(())
}

/// Has the next statement that writes on-call time with `write` fail, once.
async fn fail_next(w: &OnCallWorld, write: &str) -> TestResult {
    let sql = format!(
        r#"DROP FUNCTION IF EXISTS fail_once CASCADE;
           DROP SEQUENCE IF EXISTS failures;
           CREATE SEQUENCE failures;
           CREATE FUNCTION fail_once() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
             IF nextval('failures') = 1 THEN RAISE EXCEPTION 'the write failed'; END IF;
             RETURN NULL;
           END $$;
           CREATE TRIGGER fail_once BEFORE {write} ON "OnCallDutyPolicyTimeLog"
             FOR EACH STATEMENT EXECUTE FUNCTION fail_once();"#
    );
    run_sql(&w.pool, sql).await
}

#[tokio::test]
async fn a_shift_whose_time_cannot_be_written_is_told_once_and_put_right_with_the_next_run(
) -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    hear_of_shifts(&w, &[BOB, CAT, DAN]).await?;
    let nights = w.schedule("Nights", &[BOB, CAT, DAN]).await?;
    let level = Level {
        schedules: &[nights],
        minutes: 5,
        ..Level::default()
    };
    w.policy_of("Payments", &[level]).await?;
    let start = Utc::now();
    hand_over(&w, start).await?;
    assert_eq!(on_call_time(&w).await?, ["Payments: Bob on Nights"]);
    let time_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OnCallDutyPolicyTimeLog" WHERE "deletedAt" IS NULL"#,
    )
    .fetch_all(&w.pool)
    .await?;
    assert!(!time_ids.is_empty());
    assert!(time_ids.iter().all(|id| id.get_version_num() == 7));

    for (days, write, [ended, begun, next], left, right) in [
        (
            1,
            "UPDATE",
            ["bob", "cat", "dan"],
            &["Payments: Bob on Nights"][..],
            "Payments: Cat on Nights",
        ),
        (
            2,
            "INSERT",
            ["cat", "dan", "bob"],
            &[],
            "Payments: Dan on Nights",
        ),
    ] {
        fail_next(&w, write).await?;
        let handed_over = start + Duration::days(days);
        let mut expected = [
            told(ended, "You are no longer on-call for Payments"),
            told(begun, "You are now on-call for Payments"),
            told(next, "You are next on-call for Payments"),
        ];
        expected.sort();
        assert_eq!(hand_over(&w, handed_over).await?, expected, "{write}");
        assert_eq!(on_call_time(&w).await?, left, "{write}");

        let a_minute_later = handed_over + Duration::minutes(1);
        assert_eq!(hand_over(&w, a_minute_later).await?, NOBODY, "{write}");
        assert_eq!(on_call_time(&w).await?, [right], "{write}");
        // Nothing is left to do until the next hand-off.
        let is_due: bool = sqlx::query_scalar(
            r#"SELECT "rosterHandoffAt" <= $2 FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
        )
        .bind(nights)
        .bind(a_minute_later)
        .fetch_one(&w.pool)
        .await?;
        assert!(!is_due, "{write}");
    }
    Ok(())
}

/// A schedule that one policy pages follows that policy's own overrides; what two policies page, it
/// follows the project's alone.
#[tokio::test]
async fn a_schedule_follows_the_overrides_of_the_one_policy_in_service_that_pages_it() -> TestResult
{
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let nights = w.schedule("Nights", &[BOB, CAT]).await?;
    let level = Level {
        schedules: &[nights],
        minutes: 5,
        ..Level::default()
    };
    let payments = w.policy_of("Payments", &[level]).await?;
    let old = w.policy_of("Old payments", &[level]).await?;
    let now = Utc::now();
    let cover = json!({
        "projectId": PROJECT,
        "onCallDutyPolicyId": payments,
        "overrideUserId": BOB,
        "routeAlertsToUserId": DAN,
        "startsAt": now - Duration::hours(1),
        "endsAt": now + Duration::hours(1),
    });
    w.create_row("OnCallDutyPolicyUserOverride", cover).await?;
    hand_over(&w, Utc::now()).await?;
    assert_eq!(on_call_in(&w, nights).await?.as_deref(), Some("Bob"));
    for (is_archived, on_call) in [(true, "Dan"), (false, "Bob")] {
        archive(&w, old, is_archived).await?;
        assert_eq!(on_call_in(&w, nights).await?.as_deref(), Some(on_call));
    }
    w.delete("OnCallDutyPolicy", old).await?;
    assert_eq!(on_call_in(&w, nights).await?.as_deref(), Some("Dan"));
    Ok(())
}

#[tokio::test]
async fn an_update_ends_the_on_call_time_left_open_on_archived_policies() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[(&[ADA], 5)]).await?;
    let old = w.policy("Old payments", &[(&[ADA, BOB], 5)]).await?;
    let left_open = format!(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog" ("version", "projectId", "onCallDutyPolicyId", "userId", "startsAt")
           VALUES (1, '{PROJECT}', '{payments}', '{ADA}', '2026-01-01T00:00:00Z'),
                  (1, '{PROJECT}', '{old}', '{ADA}', '2026-01-01T00:00:00Z'),
                  (1, '{PROJECT}', '{old}', '{BOB}', '2026-03-01T00:00:00Z');
           UPDATE "OnCallDutyPolicy" SET "isArchived" = true, "updatedAt" = '2026-02-01T00:00:00Z'
           WHERE "_id" = '{old}'"#
    );
    run_sql(&w.pool, left_open).await?;
    for _ in 0..2 {
        run_sql(&w.pool, END_TIME_LEFT_OPEN.to_string()).await?;
        let ends: Vec<(Uuid, Uuid, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "onCallDutyPolicyId", "userId", "endsAt" FROM "OnCallDutyPolicyTimeLog"
               ORDER BY "endsAt" NULLS LAST"#,
        )
        .fetch_all(&w.pool)
        .await?;
        // Archived in February; Bob's shift of March was logged all the same, and lasted no time.
        assert_eq!(
            ends,
            [
                (old, ADA, Some("2026-02-01T00:00:00Z".parse()?)),
                (old, BOB, Some("2026-03-01T00:00:00Z".parse()?)),
                (payments, ADA, None),
            ]
        );
    }
    Ok(())
}
