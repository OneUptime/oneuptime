//! `OnCallDutyPolicyExecutionLog:TimeoutStuckExecutions`, against a database copied from
//! Node's baseline: what Node's job tests pin (`TimeoutStuckExecutionsDirectPage`,
//! `TimeoutStuckExecutionsWaiting`, `TimeoutStuckExecutionsHandOver`).

use super::RecordingCache;
use crate::common::{AnyError, TestResult};
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::policy_runs::in_flight::PageAgainClaim;
use ou_domain_incidents::policy_runs::in_flight::{
    keep_level_in_flight, level_in_flight, LevelInFlight, PageAgainInFlight, PageStart,
};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::policy_runs::runs::{
    hand_started_run_to_escalation, keep_page_again_start_if_missing, page_again_in_flight_of_run,
};
use ou_domain_incidents::policy_runs::stuck::{
    settle_stuck_runs, StuckIn, StuckRunsDeps, StuckRunsSettled,
    ON_CALL_DIRECT_PAGE_NEVER_STARTED_MESSAGE, ON_CALL_DIRECT_PAGE_TIMED_OUT_MESSAGE,
    ON_CALL_POLICY_RUN_NEVER_STARTED_MESSAGE, ON_CALL_POLICY_RUN_TIMED_OUT_MESSAGE,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

const PROJECT: &str = "51ac0001-0000-4000-8000-000000000001";
const POLICY: &str = "51ac0002-0000-4000-8000-000000000002";
const OTHER_POLICY: &str = "51ac0003-0000-4000-8000-000000000003";
const STATE: &str = "51ac0004-0000-4000-8000-000000000004";
const SEVERITY: &str = "51ac0005-0000-4000-8000-000000000005";
const INCIDENT: &str = "51ac0006-0000-4000-8000-000000000006";
const OTHER_INCIDENT: &str = "51ac0007-0000-4000-8000-000000000007";
const RULE: &str = "51ac0008-0000-4000-8000-000000000008";
const ADA: &str = "51ac0009-0000-4000-8000-000000000009";

/// The moment each tick runs at.
fn now() -> Result<DateTime<Utc>, AnyError> {
    Utc.with_ymd_and_hms(2026, 12, 1, 12, 0, 0)
        .single()
        .ok_or_else(|| "no such moment".into())
}

/// A database copied from Node's baseline with a project, its policies and two incidents.
async fn database() -> Result<Option<(TestPgDatabase, PgPool)>, AnyError> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{PROJECT}', 1, 'Acme', 'acme');
           INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version")
           VALUES ('{POLICY}', '{PROJECT}', 'Primary', 'primary', 1),
                  ('{OTHER_POLICY}', '{PROJECT}', 'Secondary', 'secondary', 1);
           INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order",
               "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES ('{STATE}', 1, '{PROJECT}', 'Identified', 'identified', '#FF0000', 1, true, false, false);
           INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('{SEVERITY}', 1, '{PROJECT}', 'Major', 'major', '#FF0000', 1);
           INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId",
               "incidentSeverityId", "version")
           VALUES ('{INCIDENT}', '{PROJECT}', 'Checkout is down', 'checkout-is-down', '{STATE}', '{SEVERITY}', 1),
                  ('{OTHER_INCIDENT}', '{PROJECT}', 'Search is slow', 'search-is-slow', '{STATE}', '{SEVERITY}', 1);"#
    )))
    .execute(&pool)
    .await?;
    Ok(Some((database, pool)))
}

/// A run as a test writes it.
#[derive(Debug, Clone)]
struct Run {
    id: Uuid,
    status: &'static str,
    policy: Option<&'static str>,
    created_at: DateTime<Utc>,
    paging_starts_at: Option<DateTime<Utc>>,
    event_type: &'static str,
    last_rule_at: Option<DateTime<Utc>>,
    place: Option<i32>,
    page_again_number: Option<i32>,
    incident: Option<&'static str>,
    deleted: bool,
}

impl Run {
    /// A policy's run about the incident, `minutes_ago` old, still `status`.
    fn of_policy(status: &'static str, minutes_ago: i64) -> Result<Self, AnyError> {
        Ok(Self {
            id: Uuid::new_v4(),
            status,
            policy: Some(POLICY),
            created_at: now()? - Duration::minutes(minutes_ago),
            paging_starts_at: None,
            event_type: "Incident Created",
            last_rule_at: None,
            place: None,
            page_again_number: None,
            incident: Some(INCIDENT),
            deleted: false,
        })
    }

    async fn write(&self, pool: &PgPool) -> Result<Uuid, AnyError> {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "onCallDutyPolicyId",
                   "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt",
                   "pagingStartsAt", "lastEscalationRuleExecutedAt", "lastExecutedEscalationRuleOrder",
                   "pageAgainNumber", "triggeredByIncidentId", "deletedAt", "version")
               VALUES ($1, $2::uuid, $3::uuid, $4, 'Starting', $5, $6, $6, $7, $8, $9, $10, $11::uuid,
                   CASE WHEN $12 THEN now() END, 1)"#,
        )
        .bind(self.id)
        .bind(PROJECT)
        .bind(self.policy)
        .bind(self.status)
        .bind(self.event_type)
        .bind(self.created_at)
        .bind(self.paging_starts_at)
        .bind(self.last_rule_at)
        .bind(self.place)
        .bind(self.page_again_number)
        .bind(self.incident)
        .bind(self.deleted)
        .execute(pool)
        .await?;
        Ok(self.id)
    }
}

/// What a run holds after the tick.
#[derive(Debug, Clone, PartialEq)]
struct Held {
    status: String,
    status_message: String,
    last_rule_at: Option<DateTime<Utc>>,
    next_in_minutes: Option<i32>,
    version: i32,
}

async fn held(pool: &PgPool, id: Uuid) -> Result<Held, AnyError> {
    let row = sqlx::query(
        r#"SELECT "status", "statusMessage", "lastEscalationRuleExecutedAt",
                  "executeNextEscalationRuleInMinutes", "version"
           FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(Held {
        status: row.try_get("status")?,
        status_message: row.try_get("statusMessage")?,
        last_rule_at: row.try_get("lastEscalationRuleExecutedAt")?,
        next_in_minutes: row.try_get("executeNextEscalationRuleInMinutes")?,
        version: row.try_get("version")?,
    })
}

/// The server's service, with this crate's hooks, on `pool`.
fn service(pool: &PgPool) -> Result<PgService, AnyError> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &IncidentsHookDeps::default())?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// One tick with a deadline that never passes.
async fn tick(
    pool: &PgPool,
    service: &PgService,
    cache: &RecordingCache,
) -> Result<StuckRunsSettled, AnyError> {
    let deps = StuckRunsDeps {
        pool,
        service,
        cache,
        run_message_config: &RunMessageConfig::default(),
    };
    Ok(settle_stuck_runs(deps, now()?, &|| false).await?)
}

/// What is marked pending for the run's "started" feed entry.
fn started_feed_pending(cache: &RecordingCache, run: Uuid) -> Result<Option<Value>, AnyError> {
    match cache.kept(&format!("on-call-run-started-feed-pending-{run}")) {
        Some((value, _)) => Ok(Some(serde_json::from_str(&value)?)),
        None => Ok(None),
    }
}

#[tokio::test]
async fn a_policys_run_still_starting_five_minutes_on_is_handed_to_its_escalation() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    let cache = RecordingCache::default();
    let started = Run::of_policy("Started", 6)?;
    let started_id = started.write(&pool).await?;
    let scheduled = Run {
        // Read with no paging start, as Node's job reads a run still Scheduled.
        paging_starts_at: Some(now()? - Duration::minutes(1)),
        ..Run::of_policy("Scheduled", 7)?
    };
    let scheduled_id = scheduled.write(&pool).await?;
    // A run whose rule was recorded goes on from that rule, at its own moment.
    let on_its_rule = Run {
        last_rule_at: Some(now()? - Duration::minutes(4)),
        place: Some(1),
        ..Run::of_policy("Started", 9)?
    };
    let on_its_rule_id = on_its_rule.write(&pool).await?;

    let settled = tick(&pool, &service, &cache).await?;
    assert_eq!(
        settled,
        StuckRunsSettled {
            handed_over: 3,
            ended: 0,
            moved_on: 0,
        }
    );
    assert_eq!(settled.total(), 3);
    for (id, run) in [(started_id, &started), (scheduled_id, &scheduled)] {
        // From its first rule at once, due when its page was: when it was written.
        assert_eq!(
            held(&pool, id).await?,
            Held {
                status: "Executing".into(),
                status_message: "Starting".into(),
                last_rule_at: Some(run.created_at),
                next_in_minutes: Some(0),
                version: 2,
            }
        );
        assert_eq!(
            started_feed_pending(&cache, id)?,
            Some(json!({
                "kind": "Started",
                "failedTries": 0,
                "since": run.created_at.timestamp_millis(),
            }))
        );
    }
    assert_eq!(
        held(&pool, on_its_rule_id).await?,
        Held {
            status: "Executing".into(),
            status_message: "Starting".into(),
            last_rule_at: on_its_rule.last_rule_at,
            next_in_minutes: None,
            version: 2,
        }
    );
    Ok(())
}

#[tokio::test]
async fn a_run_that_waited_to_page_is_stuck_five_minutes_after_its_paging_started() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    let cache = RecordingCache::default();
    let starting = Run {
        paging_starts_at: Some(now()? - Duration::minutes(2)),
        ..Run::of_policy("Started", 60)?
    };
    let starting_id = starting.write(&pool).await?;
    let stuck = Run {
        paging_starts_at: Some(now()? - Duration::minutes(6)),
        ..Run::of_policy("Started", 60)?
    };
    let stuck_id = stuck.write(&pool).await?;
    // Too young, still paging, waiting, or deleted: never read.
    let young = Run::of_policy("Started", 3)?.write(&pool).await?;
    let executing = Run::of_policy("Executing", 60)?.write(&pool).await?;
    let waiting = Run::of_policy("Waiting", 60)?.write(&pool).await?;
    let deleted = Run {
        deleted: true,
        ..Run::of_policy("Started", 60)?
    }
    .write(&pool)
    .await?;

    let settled = tick(&pool, &service, &cache).await?;
    assert_eq!(settled.handed_over, 1);
    assert_eq!(
        held(&pool, stuck_id).await?.last_rule_at,
        stuck.paging_starts_at
    );
    for (id, status) in [
        (starting_id, "Started"),
        (young, "Started"),
        (executing, "Executing"),
        (waiting, "Waiting"),
        (deleted, "Started"),
    ] {
        let run = held(&pool, id).await?;
        assert_eq!((run.status.as_str(), run.version), (status, 1), "{id}");
    }
    Ok(())
}

#[tokio::test]
async fn a_direct_page_or_a_test_page_is_ended_in_error_in_nodes_words() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    let cache = RecordingCache::default();
    let direct = |status| -> Result<Run, AnyError> {
        Ok(Run {
            policy: None,
            ..Run::of_policy(status, 6)?
        })
    };
    let test_page = |status| -> Result<Run, AnyError> {
        Ok(Run {
            event_type: "Test Page",
            incident: None,
            ..Run::of_policy(status, 6)?
        })
    };
    let cases = [
        (direct("Started")?, ON_CALL_DIRECT_PAGE_TIMED_OUT_MESSAGE),
        (
            direct("Scheduled")?,
            ON_CALL_DIRECT_PAGE_NEVER_STARTED_MESSAGE,
        ),
        (test_page("Started")?, ON_CALL_POLICY_RUN_TIMED_OUT_MESSAGE),
        (
            test_page("Scheduled")?,
            ON_CALL_POLICY_RUN_NEVER_STARTED_MESSAGE,
        ),
    ];
    for (run, _) in &cases {
        run.write(&pool).await?;
    }
    let settled = tick(&pool, &service, &cache).await?;
    assert_eq!(settled.ended, 4);
    for (run, message) in &cases {
        let held = held(&pool, run.id).await?;
        assert_eq!(
            (held.status.as_str(), held.status_message.as_str()),
            ("Error", *message)
        );
        assert_eq!(started_feed_pending(&cache, run.id)?, None);
    }
    assert_eq!(ON_CALL_DIRECT_PAGE_TIMED_OUT_MESSAGE, "Paging timed out.");
    assert_eq!(
        ON_CALL_DIRECT_PAGE_NEVER_STARTED_MESSAGE,
        "Paging never started and was timed out."
    );
    assert_eq!(
        ON_CALL_POLICY_RUN_TIMED_OUT_MESSAGE,
        "Policy Execution timed out."
    );
    assert_eq!(
        ON_CALL_POLICY_RUN_NEVER_STARTED_MESSAGE,
        "Policy Execution never started (stuck in Scheduled) and was timed out."
    );
    Ok(())
}

/// A page again in flight, as the page-again tick keeps it.
fn claim(page_again_run_id: Option<String>, claimed_at: DateTime<Utc>) -> PageAgainClaim {
    PageAgainClaim {
        claimed_at,
        clock_started_at: claimed_at - Duration::minutes(30),
        page_again_number: 1.0,
        start_at_rule_id: Some(RULE.into()),
        acknowledged_by_user_id: Some(ADA.into()),
        minutes: 30.0,
        due_at: claimed_at,
        page_again_run_id,
    }
}

/// `claims` kept as Node keeps them, under its one key.
fn holding_claims(claims: &[(String, PageAgainClaim)]) -> RecordingCache {
    let mut kept = serde_json::Map::new();
    for (run, claim) in claims {
        kept.insert(
            run.clone(),
            json!({
                "claimedAt": claim.claimed_at.timestamp_millis(),
                "clockStartedAt": claim.clock_started_at.timestamp_millis(),
                "pageAgainNumber": claim.page_again_number,
                "startAtRuleId": claim.start_at_rule_id,
                "acknowledgedByUserId": claim.acknowledged_by_user_id,
                "minutes": claim.minutes,
                "dueAt": claim.due_at.timestamp_millis(),
                "pageAgainRunId": claim.page_again_run_id,
            }),
        );
    }
    RecordingCache::holding(
        "on-call-pages-again-in-flight-claims",
        &Value::Object(kept).to_string(),
    )
}

/// The start the stuck-run job keeps for a page again of `claim`.
fn kept_start(claim: &PageAgainClaim, now: DateTime<Utc>) -> LevelInFlight {
    LevelInFlight {
        rule_id: RULE.into(),
        started_at: now,
        heartbeat_at: now,
        stopped: true,
        first_user_ids: vec![ADA.into()],
        scheduled_send: None,
        page_start: Some(PageStart {
            started_at: claim.due_at.min(now),
            start: "page_started".into(),
        }),
        page_again: Some(PageAgainInFlight {
            start_at_rule_id: Some(RULE.into()),
            acknowledged_by_user_id: Some(ADA.into()),
            minutes: 30.0,
        }),
    }
}

#[tokio::test]
async fn a_page_again_whose_process_stopped_has_its_start_kept_before_it_is_handed_over(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    let claimed_at = now()? - Duration::minutes(10);
    // Found by its run's id.
    let by_id = Run {
        page_again_number: Some(1),
        ..Run::of_policy("Scheduled", 9)?
    };
    // Found as the page again its claim wrote: the paged run's record and policy, its number,
    // written once it was claimed.
    let paged = Run::of_policy("Executing", 40)?;
    let written = Run {
        page_again_number: Some(1),
        ..Run::of_policy("Started", 9)?
    };
    // Not it: another record, another number, or written well before the claim.
    let elsewhere = Run {
        page_again_number: Some(1),
        incident: Some(OTHER_INCIDENT),
        ..Run::of_policy("Started", 9)?
    };
    // Its start kept already: left as it is.
    let with_start = Run {
        page_again_number: Some(1),
        ..Run::of_policy("Started", 9)?
    };
    for run in [&by_id, &paged, &written, &elsewhere, &with_start] {
        run.write(&pool).await?;
    }
    let cache = holding_claims(&[
        (
            "51ac0100-0000-4000-8000-000000000100".into(),
            claim(Some(by_id.id.to_string()), claimed_at),
        ),
        (paged.id.to_string(), claim(None, claimed_at)),
        (
            "51ac0101-0000-4000-8000-000000000101".into(),
            claim(Some(with_start.id.to_string()), claimed_at),
        ),
    ]);
    let its_start = kept_start(&claim(None, claimed_at), claimed_at);
    keep_level_in_flight(&cache, &with_start.id.to_string(), &its_start).await;
    let settled = tick(&pool, &service, &cache).await?;
    assert_eq!(settled.handed_over, 4);
    assert_eq!(
        level_in_flight(&cache, &with_start.id.to_string()).await,
        Some(its_start)
    );
    assert_eq!(held(&pool, with_start.id).await?.status, "Executing");
    for run in [&by_id, &written] {
        assert_eq!(
            level_in_flight(&cache, &run.id.to_string()).await,
            Some(kept_start(&claim(None, claimed_at), now()?)),
            "{}",
            run.id
        );
        // A page again's start is its own: no "started" feed entry is marked for it.
        assert_eq!(started_feed_pending(&cache, run.id)?, None);
        assert_eq!(held(&pool, run.id).await?.status, "Executing");
    }
    assert_eq!(
        level_in_flight(&cache, &elsewhere.id.to_string()).await,
        None
    );
    assert!(started_feed_pending(&cache, elsewhere.id)?.is_some());
    Ok(())
}

#[tokio::test]
async fn a_page_agains_start_is_kept_once_and_only_for_a_run_still_starting() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let now = now()?;
    let claim = claim(None, now - Duration::minutes(10));
    let cache = RecordingCache::default();
    let starting = Run::of_policy("Started", 9)?.write(&pool).await?;
    assert!(keep_page_again_start_if_missing(&pool, &cache, starting, &claim, now).await?);
    // Kept already: left as it is.
    assert!(!keep_page_again_start_if_missing(&pool, &cache, starting, &claim, now).await?);
    // Gone, paging, or with a level started: nothing to keep.
    let executing = Run::of_policy("Executing", 9)?.write(&pool).await?;
    let placed = Run {
        place: Some(2),
        ..Run::of_policy("Started", 9)?
    }
    .write(&pool)
    .await?;
    for run in [Uuid::new_v4(), executing, placed] {
        assert!(!keep_page_again_start_if_missing(&pool, &cache, run, &claim, now).await?);
        assert_eq!(level_in_flight(&cache, &run.to_string()).await, None);
    }
    // A start Valkey did not take is an error, for the job to log and hand the run over all
    // the same.
    let down = RecordingCache::default();
    down.fail_writes();
    let refused = keep_page_again_start_if_missing(&pool, &down, starting, &claim, now).await;
    assert!(refused.is_err_and(|err| err.to_string()
        == format!(
            "Could not keep the start of the page again of on-call execution log {starting}."
        )));
    let service = service(&pool)?;
    let stuck = Run {
        page_again_number: Some(1),
        ..Run::of_policy("Started", 9)?
    };
    stuck.write(&pool).await?;
    let claims = holding_claims(&[(
        "51ac0100-0000-4000-8000-000000000100".into(),
        PageAgainClaim {
            page_again_run_id: Some(stuck.id.to_string()),
            ..claim.clone()
        },
    )]);
    claims.fail_writes();
    let settled = tick(&pool, &service, &claims).await?;
    // The page again, with the two runs above still starting.
    assert_eq!(settled.handed_over, 3);
    assert_eq!(held(&pool, stuck.id).await?.status, "Executing");
    assert_eq!(level_in_flight(&claims, &stuck.id.to_string()).await, None);
    Ok(())
}

#[tokio::test]
async fn a_page_again_in_flight_that_cannot_be_read_is_none() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let now = now()?;
    let run = Run {
        page_again_number: Some(1),
        ..Run::of_policy("Started", 9)?
    };
    run.write(&pool).await?;
    // A claim of a run that is not a run's id names no run that can be read.
    let not_an_id = [(
        "not-a-run".to_string(),
        claim(None, now - Duration::minutes(10)),
    )];
    assert_eq!(
        page_again_in_flight_of_run(&pool, run.id, &not_an_id).await,
        None
    );
    // A run gone, a direct page, or a run of no record matches no claim.
    let claims = [(
        Uuid::new_v4().to_string(),
        claim(None, now - Duration::minutes(10)),
    )];
    let direct = Run {
        policy: None,
        page_again_number: Some(1),
        ..Run::of_policy("Started", 9)?
    };
    let of_no_record = Run {
        incident: None,
        page_again_number: Some(1),
        ..Run::of_policy("Started", 9)?
    };
    for other in [&direct, &of_no_record] {
        other.write(&pool).await?;
    }
    for id in [Uuid::new_v4(), direct.id, of_no_record.id, run.id] {
        assert_eq!(page_again_in_flight_of_run(&pool, id, &claims).await, None);
    }
    // A claim whose run is another number's, or written before the claim's slack.
    let mut early = claim(None, run.created_at + Duration::seconds(31));
    early.page_again_number = 1.0;
    let mut other_number = claim(None, now - Duration::minutes(10));
    other_number.page_again_number = 2.0;
    for claim in [early, other_number] {
        let claims = [(run.id.to_string(), claim)];
        assert_eq!(
            page_again_in_flight_of_run(&pool, run.id, &claims).await,
            None
        );
    }
    pool.close().await;
    assert_eq!(
        page_again_in_flight_of_run(&pool, run.id, &claims).await,
        None
    );
    Ok(())
}

#[tokio::test]
async fn a_run_that_moved_on_since_it_was_read_is_left_as_it_is() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    let cache = RecordingCache::default();
    let run = Run::of_policy("Started", 6)?;
    run.write(&pool).await?;
    // The run's updates are refused, as a run another worker moved on is no longer Started.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"CREATE FUNCTION keep_run() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN RETURN NULL; END $$;
           CREATE TRIGGER keep_run BEFORE UPDATE ON "OnCallDutyPolicyExecutionLog"
           FOR EACH ROW WHEN (OLD."_id" = '{}') EXECUTE FUNCTION keep_run();"#,
        run.id
    )))
    .execute(&pool)
    .await?;
    let settled = tick(&pool, &service, &cache).await?;
    assert_eq!(
        settled,
        StuckRunsSettled {
            handed_over: 0,
            ended: 0,
            moved_on: 1,
        }
    );
    assert_eq!(started_feed_pending(&cache, run.id)?, None);
    assert!(!hand_started_run_to_escalation(&pool, run.id, now()?, StuckIn::Scheduled).await);
    pool.close().await;
    assert!(!hand_started_run_to_escalation(&pool, run.id, now()?, StuckIn::Started).await);
    Ok(())
}

#[tokio::test]
async fn the_runs_are_read_500_at_a_time_while_the_deadline_lasts() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    let cache = RecordingCache::default();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "onCallDutyPolicyId",
               "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt",
               "version")
           SELECT gen_random_uuid(), $1::uuid, $2::uuid, 'Started', 'Starting', 'Incident Created',
               $3, $3, 1
           FROM generate_series(1, 501)"#,
    )
    .bind(PROJECT)
    .bind(POLICY)
    .bind(now()? - Duration::minutes(6))
    .execute(&pool)
    .await?;
    let settled = tick(&pool, &service, &cache).await?;
    assert_eq!(settled.handed_over, 501);

    // A deadline that has passed reads nothing; one that passes after a run stops there.
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    for _ in 0..3 {
        Run::of_policy("Started", 6)?.write(&pool).await?;
    }
    let service = self::service(&pool)?;
    let deps = StuckRunsDeps {
        pool: &pool,
        service: &service,
        cache: &cache,
        run_message_config: &RunMessageConfig::default(),
    };
    assert!(format!("{deps:?}").starts_with("StuckRunsDeps"));
    let passed = settle_stuck_runs(deps, now()?, &|| true).await?;
    assert_eq!(passed, StuckRunsSettled::default());
    let asked = AtomicUsize::new(0);
    let one_run = || asked.fetch_add(1, Ordering::SeqCst) >= 2;
    let settled = settle_stuck_runs(deps, now()?, &one_run).await?;
    assert_eq!(settled.handed_over, 1);
    Ok(())
}

#[tokio::test]
async fn a_database_that_cannot_be_read_or_written_fails_the_tick() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let cache = RecordingCache::default();
    let direct = Run {
        policy: None,
        ..Run::of_policy("Started", 6)?
    };
    direct.write(&pool).await?;
    // The run's end is refused.
    sqlx::raw_sql(
        r#"CREATE FUNCTION refuse_end() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN RAISE EXCEPTION 'no'; END $$;
           CREATE TRIGGER refuse_end BEFORE UPDATE ON "OnCallDutyPolicyExecutionLog"
           FOR EACH ROW EXECUTE FUNCTION refuse_end();"#,
    )
    .execute(&pool)
    .await?;
    let service = service(&pool)?;
    assert!(tick(&pool, &service, &cache).await.is_err());
    pool.close().await;
    assert!(tick(&pool, &service, &cache).await.is_err());
    let now = now()?;
    assert!(
        keep_page_again_start_if_missing(&pool, &cache, direct.id, &claim(None, now), now)
            .await
            .is_err()
    );
    Ok(())
}
