//! Somebody escalates their page in a moment in which their run cannot simply go on (#17871):
//! others on their level are still to be paged, the last of them escalates too, or the database
//! fails. The others are paged all the same, and the next level is as soon as nobody is left.

use crate::failed_starts_pg::run_sql;
use crate::on_call_world::{Kind, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, DAN};
use crate::two_at_once_pg::{on_level, stands, wait_until};
use ou_domain_incidents::escalation::{PassOnOutcomeKind, PassOnResult};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

/// A run gets a line.
pub(crate) const NEW_LINE: &str = r#"INSERT ON "OnCallDutyPolicyExecutionLogTimeline""#;
/// A line of a run says something else.
const CHANGED_LINE: &str = r#"UPDATE ON "OnCallDutyPolicyExecutionLogTimeline""#;
/// A run moves on.
const MOVE: &str = r#"UPDATE OF "lastEscalationRuleExecutedAt" ON "OnCallDutyPolicyExecutionLog""#;

/// It waits until nobody holds it up ([`hold_up`]).
pub(crate) const WAITS: &str = "PERFORM pg_advisory_xact_lock_shared(17871);";
/// It fails once after [`fail_next`].
const FAILS_ONCE: &str = "IF nextval('away.times') = 1 THEN
                              RAISE EXCEPTION 'the connection was lost';
                          END IF;";

/// Has PostgreSQL do `first` before a `change` whose row is `such`.
pub(crate) async fn before(w: &OnCallWorld, change: &str, such: &str, first: &str) -> TestResult {
    run_sql(
        w,
        &format!(
            r#"CREATE SCHEMA away;
               CREATE SEQUENCE away.times START 2;
               CREATE FUNCTION away.first() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN {first} RETURN NEW; END $$;
               CREATE TRIGGER first BEFORE {change}
               FOR EACH ROW WHEN ({such}) EXECUTE FUNCTION away.first()"#
        ),
    )
    .await
}

pub(crate) fn about(person: Uuid) -> String {
    format!(r#"NEW."alertSentToUserId" = '{person}'"#)
}

/// Holds up whatever [`WAITS`], until the answer is committed.
pub(crate) async fn hold_up(w: &OnCallWorld) -> TestResult<Transaction<'static, Postgres>> {
    let mut held_up = w.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(17871)")
        .execute(&mut *held_up)
        .await?;
    Ok(held_up)
}

async fn fail_next(w: &OnCallWorld) -> TestResult {
    run_sql(w, "ALTER SEQUENCE away.times RESTART WITH 1").await
}

/// Escalates `person`'s page about the record.
async fn escalate(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
    person: Uuid,
) -> TestResult<PassOnResult> {
    let run = w.runs(kind, record).await?.remove(0).id;
    let escalated = w
        .engine()
        .pass_on_execution(&run.to_string(), &person.to_string(), None)
        .await?;
    let refusal = escalated.refusal;
    Ok(escalated
        .result
        .ok_or_else(|| format!("{refusal:?} for {person}"))?)
}

/// Waits until as many people are notified about the record who have not escalated, and answers
/// their names in order.
async fn paged(w: &OnCallWorld, kind: Kind, record: Uuid, count: usize) -> TestResult<Vec<String>> {
    let mut people = w.wait_for_people(kind, record, count).await?;
    people.sort();
    Ok(people)
}

/// Ada escalates as soon as she has her page, and her level has not come to Bob and Cat yet. They
/// are paged all the same, and Ada hears that they are. Once they escalate too, the policy goes
/// on, or ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_others_on_a_level_are_paged_whoever_escalates_meanwhile() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    before(&w, NEW_LINE, &about(BOB), WAITS).await?;
    let all: &[Uuid] = &[ADA, BOB, CAT];
    let last = w.policy("Payments", &[(all, 30)]).await?;
    let first = w.policy("Database", &[(all, 30), (&[DAN], 30)]).await?;
    for (kind, policy) in [(Kind::Incident, last), (Kind::Alert, first)] {
        let held_up = hold_up(&w).await?;
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        assert_eq!(paged(&w, kind, record, 1).await?, ["Ada"], "{kind:?}");
        let ada = escalate(&w, kind, record, ADA).await?;
        assert_eq!(ada.outcome, PassOnOutcomeKind::OthersStillPaged, "{kind:?}");
        assert_eq!(ada.still_paged_names, ["Bob Kahn", "Cat Stevens"]);

        held_up.commit().await?;
        assert_eq!(paged(&w, kind, record, 2).await?, ["Bob", "Cat"]);
        w.settle().await;
        assert_eq!(stands(&w, kind, record).await?, on_level(1), "{kind:?}");

        let bob = escalate(&w, kind, record, BOB).await?;
        assert_eq!(bob.outcome, PassOnOutcomeKind::OthersStillPaged, "{kind:?}");
        let cat = escalate(&w, kind, record, CAT).await?;
        if policy == last {
            assert_eq!(cat.outcome, PassOnOutcomeKind::PagingStopped);
            let (status, message, _) = stands(&w, kind, record).await?;
            assert_eq!(status, "Execution Completed", "{message}");
            assert_eq!(
                message,
                "Execution completed: everybody it paged escalated it."
            );
        } else {
            assert_eq!(cat.outcome, PassOnOutcomeKind::NextRulePaged);
            assert_eq!(paged(&w, kind, record, 1).await?, ["Dan"]);
        }
    }
    Ok(())
}

/// The database fails once as the level comes to Bob, and Ada escalates before the job of the
/// next minute goes on with it. It pages Bob and Cat then, and the next level waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_that_was_cut_short_is_finished_although_somebody_escalated() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    before(&w, NEW_LINE, &about(BOB), FAILS_ONCE).await?;
    let policy = w
        .policy("Payments", &[(&[ADA, BOB, CAT], 30), (&[DAN], 30)])
        .await?;
    for kind in [Kind::Incident, Kind::Alert] {
        fail_next(&w).await?;
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        assert_eq!(paged(&w, kind, record, 1).await?, ["Ada"], "{kind:?}");
        w.settle().await;
        let ada = escalate(&w, kind, record, ADA).await?;
        assert_eq!(ada.outcome, PassOnOutcomeKind::OthersStillPaged, "{kind:?}");
        assert_eq!(ada.still_paged_names, ["Bob Kahn", "Cat Stevens"]);

        w.run_job(1).await?;
        assert_eq!(paged(&w, kind, record, 2).await?, ["Bob", "Cat"]);
        assert_eq!(stands(&w, kind, record).await?, on_level(1), "{kind:?}");
    }
    Ok(())
}

/// Bob cannot be reached, and his level finds that out only after Ada has escalated. Nobody is
/// left on it then, and the job of the next minute goes on to the next level.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_level_whose_others_cannot_be_reached_is_left_within_a_minute() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    before(&w, NEW_LINE, &about(BOB), WAITS).await?;
    run_sql(
        &w,
        &format!(r#"UPDATE "UserEmail" SET "isVerified" = false WHERE "userId" = '{BOB}'"#),
    )
    .await?;
    let policy = w
        .policy("Payments", &[(&[ADA, BOB], 30), (&[CAT], 30), (&[DAN], 30)])
        .await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let held_up = hold_up(&w).await?;
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        assert_eq!(paged(&w, kind, record, 1).await?, ["Ada"], "{kind:?}");
        let ada = escalate(&w, kind, record, ADA).await?;
        assert_eq!(ada.outcome, PassOnOutcomeKind::OthersStillPaged, "{kind:?}");

        held_up.commit().await?;
        wait_until("the level is paged to its end", async || {
            Ok(stands(&w, kind, record).await? == on_level(1))
        })
        .await?;
        for _ in 0..2 {
            w.run_job(0).await?;
            w.settle().await;
            assert_eq!(w.people_notified(kind, record).await?, ["Cat"], "{kind:?}");
            assert_eq!(stands(&w, kind, record).await?, on_level(2), "{kind:?}");
        }
    }
    Ok(())
}

/// The database fails after Ada's escalation is written, as the run is to move on. Her page is
/// escalated all the same, and the job of the next minute pages the next level, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_escalation_that_stopped_half_way_pages_the_next_level_within_a_minute() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    before(&w, MOVE, "true", FAILS_ONCE).await?;
    let policy = w
        .policy("Payments", &[(&[ADA], 30), (&[BOB], 30), (&[CAT], 30)])
        .await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        assert_eq!(paged(&w, kind, record, 1).await?, ["Ada"], "{kind:?}");
        w.settle().await;
        fail_next(&w).await?;
        let ada = escalate(&w, kind, record, ADA).await?;
        assert_eq!(ada.outcome, PassOnOutcomeKind::NextRulePaged, "{kind:?}");
        assert!(w.people_notified(kind, record).await?.is_empty());

        for _ in 0..2 {
            w.run_job(0).await?;
            w.settle().await;
            assert_eq!(w.people_notified(kind, record).await?, ["Bob"], "{kind:?}");
            assert_eq!(stands(&w, kind, record).await?, on_level(2), "{kind:?}");
        }
    }
    Ok(())
}

/// Ada and Bob are the last two on their level and escalate in the same moment: each still finds
/// the other on it. The next level is paged at once, and once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_last_two_on_a_level_escalate_in_the_same_moment() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    before(&w, CHANGED_LINE, r#"NEW."status" = 'Passed On'"#, WAITS).await?;
    let policy = w
        .policy("Payments", &[(&[ADA, BOB], 30), (&[CAT], 30), (&[DAN], 30)])
        .await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        assert_eq!(paged(&w, kind, record, 2).await?, ["Ada", "Bob"]);
        w.settle().await;
        let run = w.runs(kind, record).await?.remove(0).id;

        let held_up = hold_up(&w).await?;
        let both = [ADA, BOB].map(|person| {
            let engine = w.engine();
            tokio::spawn(async move {
                engine
                    .pass_on_execution(&run.to_string(), &person.to_string(), None)
                    .await
            })
        });
        wait_until("both escalations are to be written", async || {
            let waiting: i64 = sqlx::query_scalar(
                r#"SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted
                     AND database = (SELECT oid FROM pg_database WHERE datname = current_database())"#,
            )
            .fetch_one(&w.pool)
            .await?;
            Ok(waiting == 2)
        })
        .await?;
        held_up.commit().await?;
        let mut paged_next = 0;
        for one in both {
            let outcome = one.await??.result.map(|result| result.outcome);
            paged_next += usize::from(outcome == Some(PassOnOutcomeKind::NextRulePaged));
        }
        assert_eq!(paged_next, 1, "{kind:?}");
        w.settle().await;
        assert_eq!(w.people_notified(kind, record).await?, ["Cat"], "{kind:?}");
        assert_eq!(stands(&w, kind, record).await?, on_level(2), "{kind:?}");
    }
    Ok(())
}
