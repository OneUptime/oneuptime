//! A user override "for ever", which ends in the year 10000 in UTC, and a record that cannot be
//! read (#17521): neither keeps anybody else's page of the project from going out.

use crate::failed_starts_pg::run_sql;
use crate::on_call_world::{
    Kind, Level, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, DAN, FAY, PROJECT,
};
use chrono::{Duration, Utc};
use ou_testkit::CapturedLog;
use serde_json::json;
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cover_for_ever_takes_the_pages_and_stops_nobody_elses() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    // 31 December 9999, 23:59 in New York, as the Dashboard sends it.
    let cover = w
        .create_row(
            "OnCallDutyPolicyUserOverride",
            json!({
                "projectId": PROJECT,
                "overrideUserId": ADA,
                "routeAlertsToUserId": BOB,
                "startsAt": Utc::now() - Duration::hours(1),
                "endsAt": "+010000-01-01T04:59:00.000Z",
            }),
        )
        .await?;
    let is_saved: bool = sqlx::query_scalar(
        r#"SELECT "endsAt" = make_timestamptz(10000, 1, 1, 4, 59, 0, 'UTC')
           FROM "OnCallDutyPolicyUserOverride" WHERE "_id" = $1"#,
    )
    .bind(cover)
    .fetch_one(&w.pool)
    .await?;
    assert!(is_saved);

    let rota = w.schedule("Rota", &[ADA]).await?;
    let level = Level {
        minutes: 5,
        ..Level::default()
    };
    let named = w
        .policy_of(
            "Named",
            &[Level {
                people: &[ADA],
                ..level
            }],
        )
        .await?;
    let on_call = w
        .policy_of(
            "On call",
            &[Level {
                schedules: &[rota],
                ..level
            }],
        )
        .await?;
    let another = w.policy("Another", &[(&[CAT], 5)]).await?;
    for kind in Kind::ALL {
        for (policy, person) in [(named, "Bob"), (on_call, "Bob"), (another, "Cat")] {
            let record = w.open(kind, Severity::Critical, &[policy]).await?;
            let people = w.wait_for_people(kind, record, 1).await?;
            assert_eq!(people, [person], "{kind:?}");
        }
    }

    // It is changed like any other.
    let yesterday = Utc::now() - Duration::days(1);
    let refused = w
        .change(
            "OnCallDutyPolicyUserOverride",
            cover,
            json!({"endsAt": yesterday}),
        )
        .await;
    assert!(refused.is_err(), "its end was moved to the past");
    w.delete("OnCallDutyPolicyUserOverride", cover).await?;
    let record = w.open(Kind::Incident, Severity::Critical, &[named]).await?;
    let people = w.wait_for_people(Kind::Incident, record, 1).await?;
    assert_eq!(people, ["Ada"]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_that_cannot_be_read_costs_only_itself() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let tomorrow = Utc::now() + Duration::days(1);
    w.away(FAY, Some(DAN), tomorrow).await?;
    w.away(ADA, Some(BOB), tomorrow).await?;
    let broken_team = w.team("Broken", &[DAN]).await?;
    let team = w.team("Night", &[CAT]).await?;
    let broken_rota = w.schedule("Broken", &[DAN]).await?;
    let rota = w.schedule("Rota", &[ADA]).await?;
    let policy = w
        .policy_of(
            "Main",
            &[
                Level {
                    people: &[DAN],
                    minutes: 5,
                    ..Level::default()
                },
                Level {
                    teams: &[broken_team, team],
                    schedules: &[broken_rota, rota],
                    minutes: 5,
                    ..Level::default()
                },
            ],
        )
        .await?;
    // No date, and no name.
    run_sql(
        &w,
        &format!(
            r#"UPDATE "OnCallDutyPolicyUserOverride" SET "endsAt" = 'infinity' WHERE "overrideUserId" = '{FAY}';
               UPDATE "Team" SET "createdAt" = 'infinity' WHERE "_id" = '{broken_team}';
               UPDATE "OnCallDutyPolicySchedule" SET "rosterOffHoursUntil" = 'infinity' WHERE "_id" = '{broken_rota}';
               ALTER TABLE "OnCallDutyPolicyEscalationRule" ALTER COLUMN "name" DROP NOT NULL;
               UPDATE "OnCallDutyPolicyEscalationRule" SET "name" = NULL WHERE "order" = 1;"#
        ),
    )
    .await?;

    let log = CapturedLog::default();
    {
        let _listening = log.listen();
        let project = PROJECT.to_string();
        assert_eq!(w.store.list_overrides(&project).await?.len(), 1);
        assert!(w.store.get_team(&broken_team.to_string()).await?.is_none());
        let schedule = w.store.get_schedule(&broken_rota.to_string()).await?;
        assert!(schedule.is_none());
        let levels = w.store.list_escalation_rules(&policy.to_string()).await?;
        assert_eq!(levels.len(), 1);
    }
    let ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OnCallDutyPolicyUserOverride" WHERE "overrideUserId" = $1
           UNION ALL SELECT "_id" FROM "OnCallDutyPolicyEscalationRule" WHERE "name" IS NULL"#,
    )
    .bind(FAY)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(ids.len(), 2);
    for id in ids.into_iter().chain([broken_team, broken_rota]) {
        let id = id.to_string();
        assert!(
            log.lines()
                .iter()
                .any(|line| line.starts_with("ERROR") && line.contains(&id)),
            "the log does not name {id}: {:?}",
            log.lines()
        );
    }

    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        let mut people = w.wait_for_people(kind, record, 2).await?;
        people.sort();
        assert_eq!(people, ["Bob", "Cat"], "{kind:?}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_policy_whose_only_level_cannot_be_read_is_not_one_without_levels() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Main", &[(&[ADA], 5)]).await?;
    run_sql(
        &w,
        r#"ALTER TABLE "OnCallDutyPolicyEscalationRule" ALTER COLUMN "name" DROP NOT NULL;
           UPDATE "OnCallDutyPolicyEscalationRule" SET "name" = NULL;"#,
    )
    .await?;
    let kind = Kind::Incident;
    let record = w.open(kind, Severity::Critical, &[policy]).await?;
    w.settle().await;
    assert!(w.people_notified(kind, record).await?.is_empty());
    let messages: Vec<String> = w
        .runs(kind, record)
        .await?
        .into_iter()
        .map(|run| run.message)
        .collect();
    assert_eq!(messages.len(), 1);
    assert!(!messages[0].contains("no escalation rules"), "{messages:?}");

    run_sql(
        &w,
        r#"UPDATE "OnCallDutyPolicyEscalationRule" SET "name" = 'Level 1';"#,
    )
    .await?;
    w.run_job(1).await?;
    assert_eq!(w.people_notified(kind, record).await?, ["Ada"]);
    Ok(())
}
