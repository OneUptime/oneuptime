//! What a killed server was in the middle of, the next one on the same PostgreSQL finishes, also
//! when neither has a Valkey (#17552).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, DurationRound, TimeDelta, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::kept_values::PgKeptValues;
use ou_domain_incidents::escalation::TriggeredRecordKind;
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::policy_runs::execute_pending::{execute_pending_runs, ExecutePendingDeps};
use ou_domain_incidents::policy_runs::in_flight::{
    keep_move_on_in_flight, MoveOnInFlight, LEVELS_IN_FLIGHT_NAMESPACE,
    MOVE_ONS_IN_FLIGHT_NAMESPACE, PAGES_AGAIN_IN_FLIGHT_NAMESPACE,
};
use ou_domain_incidents::policy_runs::page_again::{page_again_after_ack_timeout, PageAgainDeps};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::readiness::PersonReadiness;
use ou_domain_incidents::record_on_call::{on_record_state_changed, RecordStateChange};
use ou_domain_incidents::schedule_math::HolidayDates;
use ou_domain_incidents::state::{DomainError, HolidayCalendarRecord, NotificationDispatcher};
use ou_testkit::TestPgDatabase;
use ou_workers::external_calendars::CalendarReadFailure;
use parking_lot::Mutex;
use sqlx::{AssertSqlSafe, PgPool};
use tokio::sync::Notify;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const PROJECT: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
const RUN: Uuid = Uuid::from_u128(0x5555_5555_5555_4555_8555_5555_5555_5555);
/// Alice, Bob and Carol are paged first, in this order, and Dan after half an hour.
const ALICE: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2221);
const BOB: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);
const CAROL: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2223);
const DAN: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2224);
const NOBODY: [Uuid; 0] = [];
const ACKNOWLEDGED: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3333);
const FIRST_LEVEL: Uuid = Uuid::from_u128(0x6666_6666_6666_4666_8666_6666_6666_6661);
const SECOND_LEVEL: Uuid = Uuid::from_u128(0x6666_6666_6666_4666_8666_6666_6666_6662);

/// A database with an open incident whose on-call policy is to be started.
struct World {
    _db: TestPgDatabase,
    pool: PgPool,
    started_at: DateTime<Utc>,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let hour_ago = Utc::now() - TimeDelta::hours(1);
        let started_at = hour_ago.duration_trunc(TimeDelta::milliseconds(1))?;
        let at = started_at.to_rfc3339();
        sqlx::raw_sql(AssertSqlSafe(format!(
            r##"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified") VALUES
                 ('{ALICE}', 1, 'alice@example.com', 'Alice', 'alice', TRUE),
                 ('{BOB}', 1, 'bob@example.com', 'Bob', 'bob', TRUE),
                 ('{CAROL}', 1, 'carol@example.com', 'Carol', 'carol', TRUE),
                 ('{DAN}', 1, 'dan@example.com', 'Dan', 'dan', TRUE);
               INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{PROJECT}', 1, 'Shop', 'shop');
               INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{PROJECT}', 1, '{PROJECT}', 'Everybody', 'everybody');
               INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               SELECT 1, '{PROJECT}', '{PROJECT}', person, TRUE
               FROM unnest(ARRAY['{ALICE}', '{BOB}', '{CAROL}', '{DAN}']::uuid[]) AS person;
               INSERT INTO "IncidentState"
                 ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState") VALUES
                 ('{PROJECT}', 1, '{PROJECT}', 'Created', 'created', '#ef4444', 1, TRUE, FALSE),
                 ('{ACKNOWLEDGED}', 1, '{PROJECT}', 'Acknowledged', 'acknowledged', '#eab308', 2, FALSE, TRUE);
               INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('{PROJECT}', 1, '{PROJECT}', 'Critical', 'critical', '#ef4444', 1);
               INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
               VALUES ('{PROJECT}', 1, '{PROJECT}', 'The shop is down', 'shop-down', '{PROJECT}', '{PROJECT}');
               INSERT INTO "OnCallDutyPolicy"
                 ("_id", "version", "projectId", "name", "slug", "acknowledgementTimeoutInMinutes")
               VALUES ('{PROJECT}', 1, '{PROJECT}', 'Shop', 'shop', 30);
               INSERT INTO "OnCallDutyPolicyEscalationRule"
                 ("_id", "version", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes") VALUES
                 ('{FIRST_LEVEL}', 1, '{PROJECT}', '{PROJECT}', 'First', 1, 30),
                 ('{SECOND_LEVEL}', 1, '{PROJECT}', '{PROJECT}', 'Second', 2, 30);
               INSERT INTO "OnCallDutyPolicyEscalationRuleUser"
                 ("version", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId", "createdAt") VALUES
                 (1, '{PROJECT}', '{PROJECT}', '{FIRST_LEVEL}', '{ALICE}', '{at}'::timestamptz - interval '3 days'),
                 (1, '{PROJECT}', '{PROJECT}', '{FIRST_LEVEL}', '{BOB}', '{at}'::timestamptz - interval '2 days'),
                 (1, '{PROJECT}', '{PROJECT}', '{FIRST_LEVEL}', '{CAROL}', '{at}'::timestamptz - interval '1 day'),
                 (1, '{PROJECT}', '{PROJECT}', '{SECOND_LEVEL}', '{DAN}', '{at}');
               INSERT INTO "OnCallDutyPolicyExecutionLog"
                 ("_id", "version", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage",
                  "userNotificationEventType", "onCallPolicyExecutionRepeatCount", "createdAt", "updatedAt")
               VALUES ('{RUN}', 1, '{PROJECT}', '{PROJECT}', '{PROJECT}', 'Scheduled', 'Scheduled.',
                  'Incident Created', 1, '{at}', '{at}');"##
        )))
        .execute(&pool)
        .await?;
        Ok(Some(Self {
            _db: db,
            pool,
            started_at,
        }))
    }

    /// When the policy has run for `minutes`.
    fn after(&self, minutes: i64) -> DateTime<Utc> {
        self.started_at + TimeDelta::minutes(minutes)
    }

    /// Alice acknowledges the incident a minute after it began, which ends its pages.
    async fn acknowledge(&self) -> TestResult {
        sqlx::raw_sql(AssertSqlSafe(format!(
            r#"UPDATE "Incident" SET "currentIncidentStateId" = '{ACKNOWLEDGED}';
               UPDATE "OnCallDutyPolicyExecutionLog" SET "acknowledgedByUserId" = '{ALICE}';"#
        )))
        .execute(&self.pool)
        .await?;
        let change = RecordStateChange {
            kind: TriggeredRecordKind::Incident,
            project_id: PROJECT,
            record_id: PROJECT,
            state_id: ACKNOWLEDGED,
            previous_state_id: Some(PROJECT),
            changed_by_user_id: Some(ALICE),
        };
        on_record_state_changed(&self.pool, None, change, self.after(1)).await?;
        Ok(())
    }

    /// Returns once a statement waits for what another transaction holds.
    async fn a_statement_is_held_up(&self) -> TestResult {
        loop {
            let is_held_up: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM pg_stat_activity
                                WHERE datname = current_database() AND wait_event_type = 'Lock')",
            )
            .fetch_one(&self.pool)
            .await?;
            if is_held_up {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// A server without Valkey, which is killed while it pages `dies_at`.
    fn server(&self, dies_at: Option<Uuid>) -> Server {
        let kept = Arc::new(PgKeptValues::new(self.pool.clone()));
        Server {
            pool: self.pool.clone(),
            cache: LocalCacheBackend::new(100).keeping_in(
                kept,
                &[
                    LEVELS_IN_FLIGHT_NAMESPACE,
                    MOVE_ONS_IN_FLIGHT_NAMESPACE,
                    PAGES_AGAIN_IN_FLIGHT_NAMESPACE,
                ],
            ),
            pager: Arc::new(Pager {
                dies_at,
                paged: Mutex::default(),
                died: Notify::new(),
            }),
        }
    }
}

struct Server {
    pool: PgPool,
    cache: LocalCacheBackend,
    pager: Arc<Pager>,
}

impl Server {
    /// Does what its job does every minute, at `now`.
    async fn work(&self, now: DateTime<Utc>) -> TestResult {
        let deps = ExecutePendingDeps {
            pool: &self.pool,
            cache: &self.cache,
            oncall_store: Arc::new(PgOnCallStore::new(self.pool.clone(), "", None)),
            dispatcher: self.pager.clone(),
            run_message_config: &RunMessageConfig::default(),
        };
        execute_pending_runs(deps, now, &|| false).await?;
        Ok(())
    }

    /// Does what its job for acknowledged incidents does every minute, at `now`.
    async fn page_again(&self, now: DateTime<Utc>) -> TestResult {
        let deps = PageAgainDeps {
            pool: &self.pool,
            cache: &self.cache,
            oncall_store: Arc::new(PgOnCallStore::new(self.pool.clone(), "", None)),
            dispatcher: self.pager.clone(),
            run_message_config: &RunMessageConfig::default(),
        };
        page_again_after_ack_timeout(deps, now, &|| false).await?;
        Ok(())
    }

    /// Whom it paged so far.
    fn paged(&self) -> Vec<Uuid> {
        self.pager.paged.lock().clone()
    }
}

/// Hands over every page, and never comes back from that of whom it dies at.
#[derive(Debug)]
struct Pager {
    dies_at: Option<Uuid>,
    paged: Mutex<Vec<Uuid>>,
    died: Notify,
}

#[async_trait]
impl NotificationDispatcher for Pager {
    async fn dispatch_page(
        &self,
        _project_id: &str,
        _execution_log_id: &str,
        user_id: &str,
        _message: &str,
    ) -> Result<bool, DomainError> {
        let person =
            Uuid::parse_str(user_id).map_err(|err| DomainError::BadData(err.to_string()))?;
        self.paged.lock().push(person);
        if self.dies_at == Some(person) {
            self.died.notify_one();
            std::future::pending::<()>().await;
        }
        Ok(true)
    }

    async fn dispatch_setup_reminder(
        &self,
        _: &str,
        _: &PersonReadiness,
    ) -> Result<(), DomainError> {
        Ok(())
    }

    async fn refresh_holiday_calendar(
        &self,
        _: &HolidayCalendarRecord,
    ) -> Result<Vec<HolidayDates>, CalendarReadFailure> {
        Ok(Vec::new())
    }
}

/// The server is killed after the second of the three people of a level.
#[tokio::test]
async fn the_rest_of_a_level_is_paged_by_the_next_server_pg() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let killed = world.server(Some(BOB));
    tokio::select! {
        ended = killed.work(world.after(0)) => return Err(format!("it was not killed: {ended:?}").into()),
        () = killed.pager.died.notified() => {}
    }
    assert_eq!(killed.paged(), [ALICE, BOB]);
    drop(killed);

    let next = world.server(None);
    next.work(world.after(1)).await?;
    assert_eq!(next.paged(), NOBODY, "the other one may still be at it");
    for minute in [3, 4] {
        next.work(world.after(minute)).await?;
        assert_eq!(next.paged(), [CAROL], "after {minute} minutes");
    }
    next.work(world.after(31)).await?;
    assert_eq!(next.paged(), [CAROL, DAN]);
    Ok(())
}

/// The server is killed when it has claimed to move the run on, and has not started the next
/// level: the run does not wait for its first level once more.
#[tokio::test]
async fn a_run_on_its_way_to_the_next_level_gets_there_pg() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let killed = world.server(None);
    killed.work(world.after(0)).await?;
    assert_eq!(killed.paged(), [ALICE, BOB, CAROL]);
    let claimed_at = world.after(30);
    let move_on = MoveOnInFlight {
        claimed_at,
        previous_last_escalation_rule_executed_at: Some(world.after(0)),
        last_executed_escalation_rule_id: Some(FIRST_LEVEL.to_string()),
        on_call_policy_execution_repeat_count: Some(1),
        passes_empty_level: false,
    };
    keep_move_on_in_flight(&killed.cache, &RUN.to_string(), &move_on).await;
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "lastEscalationRuleExecutedAt" = $2 WHERE "_id" = $1"#,
    )
    .bind(RUN)
    .bind(claimed_at)
    .execute(&world.pool)
    .await?;
    drop(killed);

    let next = world.server(None);
    next.work(world.after(32)).await?;
    assert_eq!(next.paged(), [DAN]);
    Ok(())
}

/// The server is killed when it has stopped the clock of an incident that stays acknowledged, and
/// has not written the run that pages again: the clock runs on, and they are paged again.
#[tokio::test]
async fn an_incident_that_stays_acknowledged_is_paged_about_again_pg() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.server(None).work(world.after(0)).await?;
    world.acknowledge().await?;

    // Whoever holds the policy keeps the new run from being written, and not the clock from
    // being stopped.
    let mut holder = world.pool.begin().await?;
    sqlx::query(r#"SELECT FROM "OnCallDutyPolicy" FOR UPDATE"#)
        .execute(&mut *holder)
        .await?;
    let killed = world.server(None);
    tokio::select! {
        ended = killed.page_again(world.after(31)) => return Err(format!("it was not killed: {ended:?}").into()),
        held_up = world.a_statement_is_held_up() => held_up?,
    }
    drop(killed);
    let ended: Vec<bool> = sqlx::query_scalar(
        "SELECT pg_terminate_backend(pid, 10000) FROM pg_stat_activity
         WHERE datname = current_database() AND wait_event_type = 'Lock'",
    )
    .fetch_all(&mut *holder)
    .await?;
    assert_eq!(ended, [true]);
    holder.rollback().await?;

    let next = world.server(None);
    next.page_again(world.after(33)).await?;
    assert_eq!(next.paged(), NOBODY, "the other one may still be at it");
    for minute in [37, 38] {
        next.page_again(world.after(minute)).await?;
        next.work(world.after(minute)).await?;
        assert_eq!(next.paged(), [ALICE, BOB, CAROL], "after {minute} minutes");
    }
    Ok(())
}
