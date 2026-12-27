//! What a run does when the database cannot be read for a moment (#17519): it decides nothing.
//! No held page ends because the levels of its policy could not be read, and no page again and no
//! move to the next level is forgotten: the job that runs every minute goes on with it.

use crate::failed_starts_pg::{hide, looking_away_first, open, run_sql, show, world};
use crate::on_call_world::{
    signed_in, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT, DAN, PROJECT,
};
use crate::two_at_once_pg::run_to_start;
use chrono::{DateTime, Duration, Utc};
use ou_delivery_ledger::as_last_attempt;
use ou_domain_incidents::escalation::EscalationEngine;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::policy_runs::ai_holds::{
    review_ai_first_responder_holds, ReviewAiHoldsDeps,
};
use ou_domain_incidents::policy_runs::execute_pending::{execute_pending_runs, ExecutePendingDeps};
use ou_domain_incidents::policy_runs::in_flight::{
    keep_page_again_claim, pages_again_in_flight, PageAgainClaim,
};
use ou_domain_incidents::policy_runs::page_again::{
    page_again_after_ack_timeout, settle_pages_again_in_flight, PageAgainDeps, PageAgainTickReport,
};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::record_on_call::FollowUpPaging;
use ou_domain_incidents::state::{ManualClock, NotificationDispatcher, OnCallStore};
use ou_model_hooks::record_entries::RecordFeeds;
use ou_runtime::app_metrics::notification::ON_CALL_POLICY_START_FAILURE_COUNT;
use ou_runtime::job_failures::heard;
use ou_workers::RecordOnCallPolicyStarter;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const RUNS: &str = "OnCallDutyPolicyExecutionLog";
const LEVELS: &str = "OnCallDutyPolicyEscalationRule";

fn pager(w: &OnCallWorld) -> Arc<dyn NotificationDispatcher> {
    Arc::clone(&w.pager) as Arc<dyn NotificationDispatcher>
}

/// A store that reads and writes through `pool`.
fn store_on(pool: &PgPool) -> Arc<dyn OnCallStore> {
    Arc::new(PgOnCallStore::new(pool.clone(), "test-secret", None))
}

/// Has every statement that sets `column` of a run be the last one that finds the runs, until
/// [`come_back`].
async fn go_away_after(w: &OnCallWorld, column: &str) -> TestResult {
    run_sql(
        w,
        &format!(
            r#"CREATE FUNCTION away.go_away() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN CREATE TABLE away."{RUNS}" (); RETURN NULL; END $$;
               CREATE TRIGGER go_away AFTER UPDATE OF "{column}" ON "{RUNS}"
               FOR EACH ROW EXECUTE FUNCTION away.go_away()"#
        ),
    )
    .await
}

async fn come_back(w: &OnCallWorld) -> TestResult {
    run_sql(w, &format!(r#"DROP TRIGGER go_away ON "{RUNS}""#)).await?;
    show(w, RUNS).await
}

/// A page of `policy` about the record that waits ten minutes for OneUptime AI.
async fn hold_for_ai(w: &OnCallWorld, kind: Kind, record: Uuid, policy: Uuid) -> TestResult {
    let (record_column, event) = (kind.triggered_by(), kind.event_type());
    run_sql(
        w,
        &format!(
            r#"INSERT INTO "{RUNS}" ("version", "projectId", "onCallDutyPolicyId", "{record_column}",
                   "status", "statusMessage", "userNotificationEventType", "pagingStartsAt",
                   "aiHoldOutcome", "lastExecutedEscalationRuleOrder", "onCallPolicyExecutionRepeatCount")
               VALUES (1, '{PROJECT}', '{policy}', '{record}', 'Waiting', 'Waiting for OneUptime AI.',
                   '{event}', now() + interval '10 minutes', 'Holding', 0, 1)"#
        ),
    )
    .await
}

/// OneUptime AI has not begun to look at the record after three minutes, and hands its page over.
/// The levels of the policy cannot be read just then: the first one is paged a minute later, once.
/// Only a policy that is known to have no level ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_page_ends_only_when_its_policy_is_known_to_have_no_level() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let away = looking_away_first(&w.pool);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let empty = w.policy("Empty", &[]).await?;
    let hand_over = async || {
        let handed_over = review_ai_first_responder_holds(
            ReviewAiHoldsDeps {
                pool: &away,
                service: &w.service,
                cache: w.cache.as_ref(),
                oncall_store: Arc::clone(&w.store),
                dispatcher: pager(&w),
                run_message_config: &RunMessageConfig::default(),
            },
            Utc::now() + Duration::minutes(3),
            &|| false,
        )
        .await?
        .handed_off;
        on_their_way::finish().await;
        TestResult::Ok(handed_over)
    };
    for kind in [Kind::Incident, Kind::Alert] {
        let record = w.open(kind, Severity::Critical, &[]).await?;
        hold_for_ai(&w, kind, record, policy).await?;
        hide(&w, LEVELS).await?;
        assert_eq!(hand_over().await?, 1, "{kind:?}");
        show(&w, LEVELS).await?;
        let nobody: [&str; 0] = [];
        assert_eq!(w.people_notified(kind, record).await?, nobody, "{kind:?}");
        let run = w.runs(kind, record).await?.remove(0);
        assert_eq!(run.status, "Executing", "{kind:?}: {run:?}");

        for minutes in [4, 5] {
            w.run_job(minutes).await?;
            assert_eq!(w.people_notified(kind, record).await?, ["Ada"], "{kind:?}");
        }

        let record = w.open(kind, Severity::Critical, &[]).await?;
        hold_for_ai(&w, kind, record, empty).await?;
        assert_eq!(hand_over().await?, 1, "{kind:?}");
        let run = w.runs(kind, record).await?.remove(0);
        assert_eq!(
            (run.status.as_str(), run.message.as_str()),
            (
                "Error",
                "No Escalation Rules in Policy. Please add escalation rules to this policy."
            ),
            "{kind:?}"
        );
    }
    Ok(())
}

/// Has the working hours of an on-call rule begin in two hours.
pub(crate) async fn outside_working_hours(w: &OnCallWorld, kind: Kind, rule: Uuid) -> TestResult {
    let hour =
        |from_now| json!({ "_type": "DateTime", "value": Utc::now() + Duration::hours(from_now) });
    let hours = json!({ "_type": "RestrictionTimes", "value": {
        "restictionType": "Daily",
        "dayRestrictionTimes": { "startTime": hour(2), "endTime": hour(3) },
        "weeklyRestrictionTimes": [] } });
    run_sql(
        w,
        &format!(
            r#"UPDATE "{}OnCallRule" SET "workingHours" = '{hours}', "workingHoursTimezone" = 'UTC'
               WHERE "_id" = '{rule}'"#,
            kind.table()
        ),
    )
    .await
}

/// An incident about which a policy paged Ada, and pages again after five minutes, that `person`
/// acknowledged, and the policy's run.
async fn acknowledged_by(w: &OnCallWorld, person: Uuid) -> TestResult<(Uuid, Uuid)> {
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    w.page_again_after(policy, 5).await?;
    let incident = open(w, Kind::Incident, policy).await?;
    w.settle().await;
    w.move_to(
        Kind::Incident,
        incident,
        State::Acknowledged,
        &signed_in(person),
    )
    .await?;
    w.settle().await;
    let run = w.runs(Kind::Incident, incident).await?.remove(0).id;
    Ok((incident, run))
}

/// Since when the run waits to page again.
async fn waits_since(w: &OnCallWorld, run: Uuid) -> TestResult<Option<DateTime<Utc>>> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "acknowledgementTimeoutStartedAt" FROM "{RUNS}" WHERE "_id" = $1"#
    )))
    .bind(run)
    .fetch_one(&w.pool)
    .await?)
}

/// The job that pages again, as if `minutes` had passed, reading and writing through `pool`.
async fn page_again_through(
    w: &OnCallWorld,
    pool: &PgPool,
    minutes: i64,
) -> TestResult<PageAgainTickReport> {
    let report = page_again_after_ack_timeout(
        PageAgainDeps {
            pool,
            cache: w.cache.as_ref(),
            oncall_store: Arc::clone(&w.store),
            dispatcher: pager(w),
            run_message_config: &RunMessageConfig::default(),
        },
        Utc::now() + Duration::minutes(minutes),
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    Ok(report)
}

/// The database goes away just after a run stopped waiting, before its page again is written: the
/// page again goes out once the database is back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_again_outlives_an_outage_as_it_starts() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let (incident, run) = acknowledged_by(&w, ADA).await?;
    go_away_after(&w, "acknowledgementTimeoutStartedAt").await?;
    let report = page_again_through(&w, &looking_away_first(&w.pool), 6).await?;
    assert_eq!(report.failed, 1, "{report:?}");
    come_back(&w).await?;
    assert_eq!(waits_since(&w, run).await?, None);
    assert_eq!(w.people_notified(Kind::Incident, incident).await?, ["Ada"]);

    for minutes in [12, 13] {
        w.page_again_job(minutes).await?;
        assert_eq!(
            w.people_notified(Kind::Incident, incident).await?,
            ["Ada", "Ada"],
            "{minutes}"
        );
    }
    Ok(())
}

/// A server stopped as it had paged again, before it noted that. Whether it had cannot be looked
/// up at first: the run does not wait from then on once more, to page a third time too early.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_again_that_went_out_is_looked_for_until_it_is_found() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let (incident, run) = acknowledged_by(&w, ADA).await?;
    let clock_started_at = waits_since(&w, run).await?.ok_or("it does not wait")?;
    let claimed_at = Utc::now() + Duration::minutes(6);
    w.page_again_job(6).await?;
    assert_eq!(
        w.people_notified(Kind::Incident, incident).await?,
        ["Ada", "Ada"]
    );
    keep_page_again_claim(
        w.cache.as_ref(),
        &run.to_string(),
        &PageAgainClaim {
            claimed_at,
            clock_started_at,
            page_again_number: 1.0,
            start_at_rule_id: None,
            acknowledged_by_user_id: Some(ADA.to_string()),
            minutes: 5.0,
            due_at: clock_started_at + Duration::minutes(5),
            page_again_run_id: None,
        },
    )
    .await;
    let settle = async |pool: &PgPool, minutes: i64| {
        let now = Utc::now() + Duration::minutes(minutes);
        settle_pages_again_in_flight(pool, w.cache.as_ref(), now).await
    };

    // What the run is about cannot be read. Since when it waits can be written.
    run_sql(
        &w,
        &format!(
            r#"CREATE VIEW away."{RUNS}" AS
               SELECT "_id", "version", "updatedAt", "deletedAt", "acknowledgementTimeoutStartedAt"
               FROM public."{RUNS}""#
        ),
    )
    .await?;
    assert_eq!(settle(&looking_away_first(&w.pool), 12).await, 0);
    assert_eq!(waits_since(&w, run).await?, None);
    assert_eq!(pages_again_in_flight(w.cache.as_ref()).await.len(), 1);

    assert_eq!(settle(&w.pool, 13).await, 1);
    assert_eq!(waits_since(&w, run).await?, None);
    assert!(pages_again_in_flight(w.cache.as_ref()).await.is_empty());
    Ok(())
}

/// Who acknowledged the incident cannot be read when it is to page again: they are paged first a
/// minute later. When that goes on for five minutes, the level is paged without them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_again_waits_a_little_to_know_who_acknowledged() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let away = looking_away_first(&w.pool);
    for (seen_again_after, paged_again) in [(7, vec!["Cat", "Ada"]), (12, vec!["Ada"])] {
        let (incident, _) = acknowledged_by(&w, CAT).await?;
        hide(&w, "IncidentStateTimeline").await?;
        for minutes in 6..seen_again_after {
            let report = page_again_through(&w, &away, minutes).await?;
            if minutes < 10 {
                assert_eq!(report.failed, 1, "{minutes}: {report:?}");
                assert_eq!(w.people_notified(Kind::Incident, incident).await?, ["Ada"]);
            }
        }
        show(&w, "IncidentStateTimeline").await?;
        page_again_through(&w, &away, seen_again_after).await?;
        let people = w.people_notified(Kind::Incident, incident).await?;
        assert_eq!(people[1..], paged_again, "{seen_again_after}");
        w.move_to(Kind::Incident, incident, State::Resolved, &signed_in(CAT))
            .await?;
        w.settle().await;
    }
    Ok(())
}

/// The database goes away as a run moves on to its next level: the level is paged as soon as the
/// database is back, not after another whole wait, and nobody of the level before is paged again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_next_level_is_paged_when_an_outage_ends() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30), (&[BOB], 30)]).await?;
    let incident = open(&w, Kind::Incident, policy).await?;
    w.settle().await;
    let job = async |store: Arc<dyn OnCallStore>, minutes: i64| {
        execute_pending_runs(
            ExecutePendingDeps {
                pool: &w.pool,
                cache: w.cache.as_ref(),
                oncall_store: store,
                dispatcher: pager(&w),
                run_message_config: &RunMessageConfig::default(),
            },
            Utc::now() + Duration::minutes(minutes),
            &|| false,
        )
        .await?;
        on_their_way::finish().await;
        w.people_notified(Kind::Incident, incident).await
    };
    go_away_after(&w, "lastEscalationRuleExecutedAt").await?;
    let away = store_on(&looking_away_first(&w.pool));
    assert_eq!(job(away, 31).await?, ["Ada"]);
    come_back(&w).await?;

    for minutes in [33, 34] {
        assert_eq!(
            job(Arc::clone(&w.store), minutes).await?,
            ["Ada", "Bob"],
            "{minutes}"
        );
    }
    Ok(())
}

/// Runs the job that moves the runs on, as if it were `at`, with what `store` can read: how many
/// of them it tells that it could not move on.
async fn job_with(
    w: &OnCallWorld,
    store: &Arc<dyn OnCallStore>,
    at: DateTime<Utc>,
) -> TestResult<u64> {
    let words = RunMessageConfig::default();
    let deps = ExecutePendingDeps {
        pool: &w.pool,
        cache: w.cache.as_ref(),
        oncall_store: Arc::clone(store),
        dispatcher: pager(w),
        run_message_config: &words,
    };
    let (ended, failed) = heard(execute_pending_runs(deps, at, &|| false)).await;
    ended?;
    on_their_way::finish().await;
    Ok(failed.iter().map(|failed| failed.count).sum())
}

/// A step of a run that failed is tried again by the job of the next minute, also when that one
/// comes a moment early, and by none before it. Only the job that could not take it tells of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_step_that_failed_is_tried_again_by_the_next_job() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let away = store_on(&looking_away_first(&w.pool));
    let policy = w.policy("Payments", &[(&[ADA], 5), (&[BOB], 30)]).await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let record = open(&w, kind, policy).await?;
        w.settle().await;
        let failed_at = Utc::now() + Duration::minutes(6);
        hide(&w, LEVELS).await?;
        assert_eq!(job_with(&w, &away, failed_at).await?, 1, "{kind:?}");
        show(&w, LEVELS).await?;

        let too_early = failed_at + Duration::seconds(20);
        assert_eq!(job_with(&w, &away, too_early).await?, 0, "{kind:?}");
        assert_eq!(w.people_notified(kind, record).await?, ["Ada"], "{kind:?}");
        let a_moment_early = failed_at + Duration::minutes(1) - Duration::milliseconds(20);
        job_with(&w, &away, a_moment_early).await?;
        assert_eq!(
            w.people_notified(kind, record).await?,
            ["Ada", "Bob"],
            "{kind:?}"
        );
    }
    Ok(())
}

/// The levels of a policy cannot be read for as long as its runs are tried: each run ends, and
/// says how often and for how long it was tried, whether it paged anybody, what the last try
/// failed with, and what to do now.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_ran_out_of_tries_says_what_happened_and_what_to_do() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let away = store_on(&looking_away_first(&w.pool));
    let policy = w.policy("Payments", &[(&[ADA], 5), (&[BOB], 5)]).await?;
    for (kind, noun) in [(Kind::Incident, "incident"), (Kind::Alert, "alert")] {
        let waited = w.open(kind, Severity::Critical, &[]).await?;
        run_to_start(&w, kind, waited, policy, "Waiting").await?;
        let paged = open(&w, kind, policy).await?;
        let shorter = w.policy("Search", &[(&[ADA], 5), (&[BOB], 5)]).await?;
        let on_a_deleted_level = open(&w, kind, shorter).await?;
        w.settle().await;
        let first_level: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "OnCallDutyPolicyEscalationRule"
               WHERE "onCallDutyPolicyId" = $1 AND "order" = 1"#,
        )
        .bind(shorter)
        .fetch_one(&w.pool)
        .await?;
        w.delete(LEVELS, first_level).await?;
        let begin = Utc::now() + Duration::minutes(6);
        hide(&w, LEVELS).await?;
        for minutes in 0..40 {
            job_with(&w, &away, begin + Duration::minutes(minutes)).await?;
        }
        show(&w, LEVELS).await?;

        let stopped = ("move this run on", "it stopped paging");
        for (record, (tried_to, so), people) in [
            (waited, ("start this run", "nobody was paged"), vec![]),
            (paged, stopped, vec!["Ada"]),
            (on_a_deleted_level, stopped, vec!["Ada"]),
        ] {
            let runs = w.runs(kind, record).await?;
            assert_eq!(runs.len(), 1, "{runs:?}");
            assert_eq!(runs[0].status, "Error", "{runs:?}");
            assert_eq!(
                runs[0].message,
                format!(
                    "OneUptime tried 10 times in 37 minutes to {tried_to}, and every try failed, so {so}. The last try failed with: the database could not be read or written. If the {noun} still needs somebody, page them again."
                )
            );
            assert_eq!(w.people_notified(kind, record).await?, people, "{runs:?}");
        }
    }
    Ok(())
}

/// Somebody escalates after ten minutes of thirty, and that fails on one read: the next level is
/// paged when the thirty minutes are over, as it would have been.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_escalation_that_fails_does_not_put_off_the_next_level() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30), (&[BOB], 30)]).await?;
    let incident = open(&w, Kind::Incident, policy).await?;
    w.settle().await;
    let run = w.runs(Kind::Incident, incident).await?.remove(0).id;
    let engine = EscalationEngine::new(
        store_on(&looking_away_first(&w.pool)),
        pager(&w),
        Arc::new(ManualClock::new(Utc::now() + Duration::minutes(10))),
    );
    hide(&w, "OnCallDutyPolicyUserOverride").await?;
    let escalated = engine.advance_execution(&run.to_string(), None, true).await;
    assert!(escalated.is_err(), "{escalated:?}");
    show(&w, "OnCallDutyPolicyUserOverride").await?;

    w.run_job(29).await?;
    assert_eq!(w.people_notified(Kind::Incident, incident).await?, ["Ada"]);
    w.run_job(31).await?;
    assert_eq!(
        w.people_notified(Kind::Incident, incident).await?,
        ["Ada", "Bob"]
    );
    Ok(())
}

/// The runs of an incident's policies can be written neither as it is created nor by the first try
/// of the job that follows. That try fails, so that there is another: it pages the incident's own
/// policy, and the one a rule adds for its working hours still waits for them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_policy_that_could_not_be_started_is_started_by_the_next_try() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let office = w.policy("Office", &[(&[BOB], 30)]).await?;
    let (when, critical) = ("Working Hours", Severity::Critical);
    let rule = w
        .on_call_rule(Kind::Incident, "Office", when, critical, &[office])
        .await?;
    outside_working_hours(&w, Kind::Incident, rule).await?;
    run_sql(
        &w,
        &format!(
            r#"CREATE FUNCTION away.refuse() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN RAISE EXCEPTION 'the connection was lost'; END $$;
               CREATE TRIGGER refuse BEFORE INSERT ON "{RUNS}"
               FOR EACH ROW EXECUTE FUNCTION away.refuse()"#
        ),
    )
    .await?;
    let incident = w
        .open(Kind::Incident, Severity::Critical, &[policy])
        .await?;
    let follow_up = FollowUpPaging::new(
        w.pool.clone(),
        Arc::clone(&w.service),
        RecordFeeds::default(),
        w.run_feed.clone(),
    );
    let start = async || {
        follow_up
            .start_policies_for_record("Incident", PROJECT, incident)
            .await
    };
    let failed = start().await;
    assert!(failed.is_err(), "{failed:?}");
    let runs = w.runs(Kind::Incident, incident).await?;
    assert!(runs.is_empty(), "{runs:?}");
    // They count as runs that did not start once no attempt is left.
    let did_not_start = || {
        ON_CALL_POLICY_START_FAILURE_COUNT.sum_of(&[
            ("on_call.page.role", "responder"),
            ("notification.trigger.type", "incident"),
        ])
    };
    assert_eq!(did_not_start(), 0.0);
    let failed = as_last_attempt(start()).await;
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(did_not_start(), 2.0);

    run_sql(&w, &format!(r#"DROP TRIGGER refuse ON "{RUNS}""#)).await?;
    for _ in 0..2 {
        start().await?;
        w.wait_for_people(Kind::Incident, incident, 1).await?;
        w.settle().await;
        assert_eq!(w.people_notified(Kind::Incident, incident).await?, ["Ada"]);
        let mut runs: Vec<_> = w
            .runs(Kind::Incident, incident)
            .await?
            .into_iter()
            .map(|run| (run.policy, run.status))
            .collect();
        runs.sort();
        let expected = [("Office", "Waiting"), ("Payments", "Executing")];
        assert_eq!(
            runs,
            expected.map(|(policy, status)| (policy.to_string(), status.to_string()))
        );
    }
    Ok(())
}

/// Bob cannot be paged for a moment, and the level that names him second of three stops there.
/// Whoever started the level - somebody who escalated their page, or OneUptime AI as it gave a
/// page back - the job of the next minute pages Bob and Cat, and nobody twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_that_stopped_part_way_goes_on_a_minute_later_whoever_started_it() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let level: &[Uuid] = &[ADA, BOB, CAT];
    let escalated = w.policy("Escalated", &[(&[DAN], 30), (level, 30)]).await?;
    let held = w.policy("Held", &[(level, 30)]).await?;
    run_sql(
        &w,
        &format!(
            r#"CREATE SEQUENCE away.pages_of_bob;
               CREATE FUNCTION away.refuse_the_first() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN
                   IF nextval('away.pages_of_bob') = 1 THEN
                       RAISE EXCEPTION 'the connection was lost';
                   END IF;
                   RETURN NEW;
               END $$;
               CREATE TRIGGER refuse_the_first BEFORE INSERT ON "UserOnCallLog"
               FOR EACH ROW WHEN (NEW."userId" = '{BOB}')
               EXECUTE FUNCTION away.refuse_the_first()"#
        ),
    )
    .await?;

    for is_held in [false, true] {
        let what = if is_held { "held" } else { "escalated" };
        run_sql(&w, "ALTER SEQUENCE away.pages_of_bob RESTART").await?;
        let incident = if is_held {
            let incident = w.open(Kind::Incident, Severity::Critical, &[]).await?;
            hold_for_ai(&w, Kind::Incident, incident, held).await?;
            let long_ago = format!(
                r#"UPDATE "Incident" SET "createdAt" = now() - interval '3 minutes'
                   WHERE "_id" = '{incident}'"#
            );
            run_sql(&w, &long_ago).await?;
            let reviewed = review_ai_first_responder_holds(
                ReviewAiHoldsDeps {
                    pool: &w.pool,
                    service: &w.service,
                    cache: w.cache.as_ref(),
                    oncall_store: Arc::clone(&w.store),
                    dispatcher: pager(&w),
                    run_message_config: &RunMessageConfig::default(),
                },
                Utc::now(),
                &|| false,
            )
            .await?;
            assert_eq!(reviewed.handed_off, 1, "{reviewed:?}");
            incident
        } else {
            let incident = open(&w, Kind::Incident, escalated).await?;
            w.settle().await;
            let run = w.runs(Kind::Incident, incident).await?.remove(0).id;
            // His page is escalated, whatever he hears of the level that stopped.
            let _ = w
                .state()
                .escalation_engine
                .pass_on_execution(&run.to_string(), &DAN.to_string(), None)
                .await;
            incident
        };
        on_their_way::finish().await;
        let mut paged = vec!["Ada"];
        let notified = w.people_notified(Kind::Incident, incident).await?;
        assert_eq!(notified, paged, "{what}");

        paged.extend(["Bob", "Cat"]);
        for _ in 0..2 {
            w.run_job(1).await?;
            let notified = w.people_notified(Kind::Incident, incident).await?;
            assert_eq!(notified, paged, "{what}");
        }
    }
    Ok(())
}
