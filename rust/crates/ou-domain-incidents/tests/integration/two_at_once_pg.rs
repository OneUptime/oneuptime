//! Two work on one run at the same moment (#17778): the server that started it and the job that
//! comes every minute, or that job and somebody who escalates their page. One of them is held up
//! between reading or taking the run and moving it on, for as long as the test says.

use crate::failed_starts_pg::{looking_away_first, run_sql};
use crate::on_call_world::{
    Kind, Level, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, PROJECT,
};
use chrono::Utc;
use ou_cache::CacheBackend;
use ou_domain_incidents::escalation::{
    EscalationEngine, PassOnOutcomeKind, StartExecutionRequest, TriggeredRecordKind,
};
use ou_domain_incidents::paging_feed::PagingFeed;
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::policy_runs::execute_pending::{execute_pending_runs, ExecutePendingDeps};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::state::{NotificationDispatcher, OnCallStore, SystemClock};
use ou_model_hooks::DashboardUrl;
use sqlx::{Postgres, Transaction};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio::time::sleep;
use uuid::Uuid;

/// What the slow server waits for.
const HELD_UP: i64 = 17_778;

/// Far longer than anything here takes.
const SOON: Duration = Duration::from_secs(20);

/// The world, with a view of its policies that answers only once nobody holds [`HELD_UP`].
async fn world() -> TestResult<Option<OnCallWorld>> {
    let world = OnCallWorld::new().await?;
    if let Some(w) = &world {
        run_sql(
            w,
            &format!(
                r#"CREATE SCHEMA away;
                   CREATE FUNCTION away.held_up() RETURNS boolean LANGUAGE plpgsql AS
                   $$ BEGIN PERFORM pg_advisory_xact_lock_shared({HELD_UP}); RETURN true; END $$;
                   CREATE VIEW away."OnCallDutyPolicy" AS
                   SELECT * FROM public."OnCallDutyPolicy" WHERE away.held_up()"#
            ),
        )
        .await?;
    }
    Ok(world)
}

/// Another server of the installation, for which PostgreSQL is slow: it waits before it tells a
/// record's feed anything of a policy, until [`Self::goes_on`]. That is the first thing a server
/// does once it took a run, passed a level or wrote down that somebody escalated their page.
struct SlowServer {
    store: Arc<dyn OnCallStore>,
    held_up: Transaction<'static, Postgres>,
}

impl SlowServer {
    async fn of(w: &OnCallWorld) -> TestResult<Self> {
        let feed = PagingFeed::new(
            looking_away_first(&w.pool),
            Arc::clone(&w.service),
            DashboardUrl::new(true, "oneuptime.example.com"),
        )
        .with_cache(Arc::clone(&w.cache) as Arc<dyn CacheBackend>);
        let mut held_up = w.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(HELD_UP)
            .execute(&mut *held_up)
            .await?;
        Ok(Self {
            store: Arc::new(
                PgOnCallStore::new(w.pool.clone(), "test-secret", None).with_paging_feed(feed),
            ),
            held_up,
        })
    }

    /// Its job of this minute, behind the test.
    fn job(&self, w: &OnCallWorld) -> JoinHandle<TestResult> {
        let (pool, cache) = (w.pool.clone(), Arc::clone(&w.cache));
        let oncall_store = Arc::clone(&self.store);
        let dispatcher = Arc::clone(&w.pager) as Arc<dyn NotificationDispatcher>;
        tokio::spawn(async move {
            let deps = ExecutePendingDeps {
                pool: &pool,
                cache: cache.as_ref(),
                oncall_store,
                dispatcher,
                run_message_config: &RunMessageConfig::default(),
            };
            execute_pending_runs(deps, Utc::now(), &|| false).await?;
            Ok(())
        })
    }

    /// PostgreSQL answers it again.
    async fn goes_on(self) -> TestResult {
        Ok(self.held_up.commit().await?)
    }
}

/// Asks `has_happened` until it did.
pub(crate) async fn wait_until(
    what: &str,
    has_happened: impl AsyncFn() -> TestResult<bool>,
) -> TestResult {
    tokio::time::timeout(SOON, async {
        while !has_happened().await? {
            sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    })
    .await
    .map_err(|_| format!("waited in vain: {what}"))?
}

/// A run of `policy` that is to start and that nobody has started: a new one ("Scheduled"), or
/// one whose wait is over ("Waiting").
pub(crate) async fn run_to_start(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
    policy: Uuid,
    status: &str,
) -> TestResult<Uuid> {
    let run = w
        .engine()
        .schedule_execution(StartExecutionRequest {
            project_id: PROJECT.to_string(),
            on_call_duty_policy_id: policy.to_string(),
            record_kind: match kind {
                Kind::Incident => TriggeredRecordKind::Incident,
                Kind::Alert => TriggeredRecordKind::Alert,
                Kind::IncidentEpisode => TriggeredRecordKind::IncidentEpisode,
                Kind::AlertEpisode => TriggeredRecordKind::AlertEpisode,
            },
            record_id: record.to_string(),
            trigger_title: "Checkout down".to_string(),
            is_test_page: false,
        })
        .await?;
    let run = Uuid::parse_str(&run.id)?;
    sqlx::query(r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "status" = $2 WHERE "_id" = $1"#)
        .bind(run)
        .bind(status)
        .execute(&w.pool)
        .await?;
    Ok(run)
}

/// Where the record's only run stands, what it says, and the level it is on.
pub(crate) async fn stands(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
) -> TestResult<(String, String, Option<i32>)> {
    let mut runs = w.runs(kind, record).await?;
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run = runs.remove(0);
    let level = sqlx::query_scalar(
        r#"SELECT "lastExecutedEscalationRuleOrder" FROM "OnCallDutyPolicyExecutionLog"
           WHERE "_id" = $1"#,
    )
    .bind(run.id)
    .fetch_one(&w.pool)
    .await?;
    Ok((run.status, run.message, level))
}

/// A run that paged `level`, and waits for an answer.
pub(crate) fn on_level(level: i32) -> (String, String, Option<i32>) {
    (
        "Executing".to_string(),
        "First escalation rule executed...".to_string(),
        Some(level),
    )
}

/// A server takes a run that is to start, and is held up before it pages anybody. The job of
/// another finds the run, on no level yet, and pages the first. The one that took it then leaves
/// it alone: it neither ends the run nor hurries the next level.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_start_leaves_a_run_alone_that_the_job_has_started() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let one_level = w.policy("Payments", &[(&[ADA, BOB], 5)]).await?;
    let two_levels = w
        .policy("Database", &[(&[ADA, BOB], 5), (&[CAT], 5)])
        .await?;
    for (kind, policy, status) in [
        (Kind::Incident, one_level, "Scheduled"),
        (Kind::Alert, one_level, "Waiting"),
        (Kind::Alert, two_levels, "Scheduled"),
        (Kind::Incident, two_levels, "Waiting"),
    ] {
        let what = format!("{kind:?}, {status}, one level: {}", policy == one_level);
        let record = w.open(kind, Severity::Critical, &[]).await?;
        run_to_start(&w, kind, record, policy, status).await?;
        let slow = SlowServer::of(&w).await?;
        let start = slow.job(&w);
        wait_until("the slow server takes the run", async || {
            Ok(stands(&w, kind, record).await?.0 == "Executing")
        })
        .await?;
        w.run_job(0).await?;
        assert_eq!(
            w.wait_for_people(kind, record, 2).await?,
            ["Ada", "Bob"],
            "{what}"
        );

        slow.goes_on().await?;
        start.await??;
        w.settle().await;
        assert_eq!(
            w.people_notified(kind, record).await?,
            ["Ada", "Bob"],
            "{what}"
        );
        assert_eq!(stands(&w, kind, record).await?, on_level(1), "{what}");

        // What comes next comes when the first level's wait is over.
        w.run_job(6).await?;
        if policy == one_level {
            let (status, message, _) = stands(&w, kind, record).await?;
            assert_eq!(status, "Execution Completed", "{what}: {message}");
        } else {
            w.wait_for_people(kind, record, 3).await?;
            assert_eq!(stands(&w, kind, record).await?, on_level(2), "{what}");
        }
    }
    Ok(())
}

/// The people of a level were taken off it before a restart cut it short. A server goes on with
/// it, passes it, and is held up before it moves the run on. The job of another does that, to the
/// next level, and the one after that waits its turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passed_level_is_followed_by_the_next_and_not_by_two() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let level = |people| Level {
        people,
        minutes: 5,
        ..Level::default()
    };
    let policy = w
        .policy_of("Payments", &[level(&[]), level(&[BOB]), level(&[CAT])])
        .await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let record = w.open(kind, Severity::Critical, &[]).await?;
        let run = run_to_start(&w, kind, record, policy, "Executing").await?;
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
               SET "statusMessage" = 'Paging level ''Level 1''.',
                   "lastExecutedEscalationRuleId" = level."_id",
                   "lastExecutedEscalationRuleOrder" = 1,
                   "lastEscalationRuleExecutedAt" = now() - interval '3 minutes',
                   "executeNextEscalationRuleInMinutes" = 5
               FROM "OnCallDutyPolicyEscalationRule" level
               WHERE "OnCallDutyPolicyExecutionLog"."_id" = $1
                 AND level."onCallDutyPolicyId" = $2 AND level."order" = 1"#,
        )
        .bind(run)
        .bind(policy)
        .execute(&w.pool)
        .await?;

        let slow = SlowServer::of(&w).await?;
        let resumed = slow.job(&w);
        wait_until("the slow server passes the level", async || {
            Ok(!w.lines(kind, record).await?.is_empty())
        })
        .await?;
        w.run_job(0).await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Bob"]);

        slow.goes_on().await?;
        resumed.await??;
        w.settle().await;
        assert_eq!(
            w.people_notified(kind, record).await?,
            ["Bob"],
            "{kind:?}: {:?}",
            w.lines(kind, record).await?
        );
        assert_eq!(stands(&w, kind, record).await?, on_level(2), "{kind:?}");
    }
    Ok(())
}

/// Ada escalates her page as her level's wait runs out, and is held up before the run moves on.
/// The job moves it on to Bob. Ada hears that it was escalated already, and Cat, on the level
/// after his, is not paged for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn escalating_as_the_job_moves_the_run_on_pages_one_level() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w
        .policy("Payments", &[(&[ADA], 5), (&[BOB], 5), (&[CAT], 5)])
        .await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        let run = w.runs(kind, record).await?[0].id;

        let slow = SlowServer::of(&w).await?;
        let engine = EscalationEngine::new(
            Arc::clone(&slow.store),
            Arc::clone(&w.pager) as Arc<dyn NotificationDispatcher>,
            Arc::new(SystemClock),
        );
        let escalating = tokio::spawn(async move {
            engine
                .pass_on_execution(&run.to_string(), &ADA.to_string(), None)
                .await
        });
        wait_until("Ada's escalation is written", async || {
            let lines = w.lines(kind, record).await?;
            Ok(lines.iter().any(|line| line.status == "Passed On"))
        })
        .await?;
        w.run_job(6).await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Bob"]);

        slow.goes_on().await?;
        let escalated = escalating.await??;
        w.settle().await;
        assert_eq!(
            w.people_notified(kind, record).await?,
            ["Bob"],
            "{kind:?}: {:?}",
            w.lines(kind, record).await?
        );
        assert_eq!(stands(&w, kind, record).await?, on_level(2), "{kind:?}");
        assert_eq!(
            escalated.result.map(|result| result.outcome),
            Some(PassOnOutcomeKind::AlreadyEscalated),
            "{kind:?}"
        );
    }
    Ok(())
}

/// The job read a run before its level was paged, and comes to it when the level is still being
/// paged and its wait is over: everybody on the level is paged first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_that_is_still_being_paged_is_not_left() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let policy = w.policy("Payments", &[(&[ADA], 5), (&[BOB], 5)]).await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        let run = w.runs(kind, record).await?[0].id;
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
               SET "statusMessage" = 'Paging level ''Level 1''.',
                   "lastEscalationRuleExecutedAt" = now() - interval '6 minutes'
               WHERE "_id" = $1"#,
        )
        .bind(run)
        .execute(&w.pool)
        .await?;

        let moved = w
            .engine()
            .advance_execution(&run.to_string(), None, false)
            .await?;
        assert!(!moved.claimed, "{kind:?}: {moved:?}");

        // Whoever paged it is gone. The job finishes the level, and goes on a minute later.
        w.run_job(0).await?;
        assert_eq!(stands(&w, kind, record).await?, on_level(1), "{kind:?}");
        assert_eq!(w.people_notified(kind, record).await?, ["Ada"], "{kind:?}");
        w.run_job(0).await?;
        assert_eq!(w.wait_for_people(kind, record, 2).await?, ["Ada", "Bob"]);
    }
    Ok(())
}
