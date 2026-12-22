//! Comprehensive live PostgreSQL, live Valkey, and mock Slack/Teams HTTP tests for `#14051`:
//! - `OnCallDutyPolicyExecutionLog:ExecutePendingExecutions` (users, teams, schedules, policy
//!   repeats, waiting runs, handled/archived record stops, Valkey `OnCallLevelsInFlight`);
//! - `OnCallDutyPolicyExecutionLog:PageAgainAfterAcknowledgementTimeout` (`PageAgainClaim` Valkey
//!   claims, atomic clock CAS, crashed-worker clock recovery, re-paging acknowledger + current
//!   on-call, resolved-record stop, max-5 cap);
//! - `OnCallPolicyRunMessage.refresh` & `OnCallWorkspaceMessaging` (live Slack `chat.update` and
//!   Microsoft Teams Adaptive Card v1.5 activity PUT, SHA-256 `contentHash` deduplication, and
//!   `WorkspaceMessaging` trait background coalescing).

use super::RecordingCache;
use crate::common::{AnyError, TestResult};
use axum::extract::State as AxumState;
use axum::routing::{post, put};
use axum::{Json, Router};
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_domain_incidents::escalation::{
    EscalationEngine, OnCallDutyPolicyStatus, StartExecutionRequest, TriggeredRecordKind,
};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::policy_runs::execute_pending::{execute_pending_runs, ExecutePendingDeps};
use ou_domain_incidents::policy_runs::in_flight::{
    forget_level_in_flight, forget_page_again_claim, keep_level_in_flight, keep_page_again_claim,
    level_in_flight, pages_again_in_flight, LevelInFlight, PageAgainClaim,
};
use ou_domain_incidents::policy_runs::page_again::{
    clamp_ack_timeout_minutes, page_again_after_ack_timeout, PageAgainDeps,
    ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN,
};
use ou_domain_incidents::policy_runs::run_message::{
    message_key_for_run, OnCallWorkspaceMessaging, RunMessageConfig,
};
use ou_domain_incidents::schedule_math::{
    LayerConfig, RestrictionTimes, RotationInterval, RotationUnit,
};
use ou_domain_incidents::state::{
    EscalationRuleRecord, IncidentRecord, IncidentsStore, ManualClock, OnCallPolicyRecord,
    OnCallScheduleRecord, OnCallStore, ProjectRecord, RecordingNotificationDispatcher,
    StateDefinition, StateTimelineRecordKind, StoredScheduleLayer, StoredScheduleLayerUser,
    TeamRecord,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> Result<DateTime<Utc>, AnyError> {
    Ok(Utc
        .with_ymd_and_hms(y, m, d, h, min, 0)
        .single()
        .ok_or("invalid date")?)
}

async fn seed_user(pool: &PgPool, id: Uuid, name: &str, email: &str) -> TestResult {
    let slug = format!("user-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, true, 1, 'System', now(), now())
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(id)
    .bind(name)
    .bind(email)
    .bind(slug)
    .execute(pool)
    .await?;
    Ok(())
}

/// Seeds an accepted `TeamMember` row on a soft-deleted helper team so the user is
/// recognized as an accepted project member (`TeamMember.hasAcceptedInvitation = TRUE`).
async fn seed_project_member(pool: &PgPool, project_id: Uuid, user_id: Uuid) -> TestResult {
    sqlx::query(
        r#"WITH team AS (INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version",
               "createdByActorType", "createdAt", "updatedAt", "deletedAt")
               VALUES (gen_random_uuid(), $1, 'Members', gen_random_uuid()::text, 1,
               'System', now(), now(), now()) RETURNING "_id")
           INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId",
               "hasAcceptedInvitation", "version", "createdByActorType", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), team."_id", $1, $2, true, 1, 'System', now(), now()
           FROM team"#,
    )
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn seed_project_with_incident(
    pool: &PgPool,
    inc_store: &PgIncidentsStore,
    project_id: Uuid,
    incident_id: Uuid,
    created_state: Uuid,
    ack_state: Uuid,
    resolved_state: Uuid,
    initial_state: Uuid,
    now: DateTime<Utc>,
) -> TestResult {
    inc_store
        .upsert_project(ProjectRecord::new(project_id.to_string(), "Prod"))
        .await?;
    for (sid, name, ord, is_created, is_ack, is_res) in [
        (created_state, "Created", 1, true, false, false),
        (ack_state, "Acknowledged", 2, false, true, false),
        (resolved_state, "Resolved", 3, false, false, true),
    ] {
        inc_store
            .upsert_state(
                StateTimelineRecordKind::Incident,
                StateDefinition {
                    id: sid.to_string(),
                    project_id: project_id.to_string(),
                    name: name.to_string(),
                    order: Some(ord),
                    is_created_state: is_created,
                    is_acknowledged_state: is_ack,
                    is_resolved_state: is_res,
                },
            )
            .await?;
    }
    let sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Critical', 'critical', '#ff0000', 1, 1, 'System', now(), now())
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    inc_store
        .upsert_incident(IncidentRecord {
            id: incident_id.to_string(),
            project_id: project_id.to_string(),
            title: "Payments API 500s".to_string(),
            description: "Error rate exceeded 15%".to_string(),
            current_incident_state_id: initial_state.to_string(),
            incident_severity_id: Some(sev_id.to_string()),
            incident_number: 42,
            incident_number_with_prefix: "INC-42".to_string(),
            declared_at: Some(now),
            created_at: now,
            root_cause: None,
            postmortem_note: String::new(),
            postmortem_attachment_ids: Vec::new(),
            status_page_ids: Vec::new(),
            status_pages_notified_on_creation: Vec::new(),
            monitor_ids: Vec::new(),
            label_ids: Vec::new(),
            service_ids: Vec::new(),
            is_visible_on_status_page: false,
            privacy: Default::default(),
        })
        .await?;
    Ok(())
}

#[test]
fn clamp_ack_timeout_minutes_matches_node_bounds() {
    assert_eq!(clamp_ack_timeout_minutes(None), None);
    assert_eq!(clamp_ack_timeout_minutes(Some(0)), None);
    assert_eq!(clamp_ack_timeout_minutes(Some(-10)), None);
    assert_eq!(clamp_ack_timeout_minutes(Some(1)), Some(5));
    assert_eq!(clamp_ack_timeout_minutes(Some(30)), Some(30));
    assert_eq!(clamp_ack_timeout_minutes(Some(9999)), Some(1440));
}

#[tokio::test]
async fn execute_pending_escalates_users_teams_schedules_repeats_waiting_and_stops_when_handled(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let t0 = at(2026, 6, 1, 10, 0)?;
    let inc_store = PgIncidentsStore::new(pool.clone());
    let oncall_store = Arc::new(PgOnCallStore::new(pool.clone(), "enc-secret", None));
    let dispatcher = Arc::new(RecordingNotificationDispatcher::paging_through(
        oncall_store.clone(),
    ));
    let cache = RecordingCache::default();

    let project_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let st_created = Uuid::new_v4();
    let st_ack = Uuid::new_v4();
    let st_res = Uuid::new_v4();
    seed_project_with_incident(
        &pool, &inc_store, project_id, inc_id, st_created, st_ack, st_res, st_created, t0,
    )
    .await?;

    let alice = Uuid::new_v4();
    let bob = Uuid::new_v4();
    let carol = Uuid::new_v4();
    seed_user(&pool, alice, "Alice", "alice@example.com").await?;
    seed_user(&pool, bob, "Bob", "bob@example.com").await?;
    seed_user(&pool, carol, "Carol", "carol@example.com").await?;
    seed_project_member(&pool, project_id, alice).await?;
    seed_project_member(&pool, project_id, carol).await?;

    let team_id = Uuid::new_v4();
    oncall_store
        .upsert_team(TeamRecord {
            id: team_id.to_string(),
            project_id: project_id.to_string(),
            name: "Platform".to_string(),
            member_user_ids: vec![bob.to_string()],
            created_at: t0,
        })
        .await?;

    let sched_id = Uuid::new_v4();
    let layer_id = Uuid::new_v4();
    oncall_store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_id.to_string(),
            project_id: project_id.to_string(),
            name: "Primary Rotation".to_string(),
            timezone: Some("UTC".to_string()),
            layers: vec![StoredScheduleLayer {
                id: layer_id.to_string(),
                name: "Layer 1".to_string(),
                order: 1,
                holiday_calendar_id: None,
                config: LayerConfig {
                    start_date_time_of_layer: t0 - Duration::hours(2),
                    hand_off_time: t0 - Duration::hours(2),
                    rotation: RotationInterval {
                        unit: RotationUnit::Day,
                        count: 1,
                    },
                    restriction_times: RestrictionTimes::default(),
                    timezone: Some("UTC".to_string()),
                },
                layer_users: vec![StoredScheduleLayerUser {
                    id: Uuid::new_v4().to_string(),
                    user_id: carol.to_string(),
                    order: 1,
                }],
            }],
            ..OnCallScheduleRecord::default()
        })
        .await?;

    let policy_id = Uuid::new_v4();
    oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: policy_id.to_string(),
            project_id: project_id.to_string(),
            name: "Checkout Escalation".to_string(),
            repeat_policy_if_no_one_acknowledges: true,
            repeat_policy_if_no_one_acknowledges_no_of_times: 1,
            owner_team_ids: Vec::new(),
        })
        .await?;

    let rule_1 = Uuid::new_v4();
    let rule_2 = Uuid::new_v4();
    let rule_3 = Uuid::new_v4();
    for (rid, name, order, users, teams, scheds) in [
        (
            rule_1,
            "Level 1 Direct",
            1,
            vec![alice.to_string()],
            vec![],
            vec![],
        ),
        (
            rule_2,
            "Level 2 Team",
            2,
            vec![],
            vec![team_id.to_string()],
            vec![],
        ),
        (
            rule_3,
            "Level 3 Schedule",
            3,
            vec![],
            vec![],
            vec![sched_id.to_string()],
        ),
    ] {
        oncall_store
            .upsert_escalation_rule(EscalationRuleRecord {
                id: rid.to_string(),
                project_id: project_id.to_string(),
                on_call_duty_policy_id: policy_id.to_string(),
                name: name.to_string(),
                order,
                escalate_after_in_minutes: 10,
                user_ids: users,
                team_ids: teams,
                schedule_ids: scheds,
                next_in_rotation_schedule_ids: Vec::new(),
            })
            .await?;
    }

    // Start run at t0 -> Level 1 immediately pages Alice.
    let engine = EscalationEngine::new(
        oncall_store.clone(),
        dispatcher.clone(),
        Arc::new(ManualClock::new(t0)),
    );
    let (run, start_out) = engine
        .start_execution(StartExecutionRequest {
            project_id: project_id.to_string(),
            on_call_duty_policy_id: policy_id.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: inc_id.to_string(),
            trigger_title: "Payments API 500s".to_string(),
            is_test_page: false,
        })
        .await?;
    assert_eq!(start_out.paged_user_ids, vec![alice.to_string()]);

    let msg_cfg = RunMessageConfig::default();
    let deps = ExecutePendingDeps {
        pool: &pool,
        cache: &cache,
        oncall_store: oncall_store.clone(),
        dispatcher: dispatcher.clone(),
        run_message_config: &msg_cfg,
    };

    // Before wait expires (t0 + 5m) -> skipped!
    let r0 = execute_pending_runs(deps.clone(), t0 + Duration::minutes(5), &|| false).await?;
    assert_eq!(r0.advanced, 0);
    assert_eq!(r0.skipped, 1);

    // While another worker holds a fresh Valkey LevelInFlight heartbeat -> skipped!
    keep_level_in_flight(
        &cache,
        &run.id,
        &LevelInFlight {
            rule_id: rule_1.to_string(),
            started_at: t0 + Duration::minutes(10),
            heartbeat_at: t0 + Duration::minutes(10),
            stopped: false,
            first_user_ids: Vec::new(),
            scheduled_send: None,
            page_start: None,
            page_again: None,
        },
    )
    .await;
    let r_held = execute_pending_runs(deps.clone(), t0 + Duration::minutes(11), &|| false).await?;
    assert_eq!(r_held.advanced, 0);
    assert_eq!(r_held.skipped, 1);
    forget_level_in_flight(&cache, &run.id).await;

    // At t0 + 11m -> escalates to Level 2 (Team -> Bob paged, UserOnCallLog + Timeline written!).
    let r1 = execute_pending_runs(deps.clone(), t0 + Duration::minutes(11), &|| false).await?;
    assert_eq!(r1.advanced, 1);
    assert!(level_in_flight(&cache, &run.id).await.is_none());
    let after_l2 = oncall_store
        .get_execution_log(&run.id)
        .await?
        .ok_or("missing run")?;
    assert_eq!(
        after_l2.last_executed_escalation_rule_id.as_deref(),
        Some(rule_2.to_string().as_str())
    );
    assert!(dispatcher
        .sent()
        .iter()
        .any(|d| d.target_id.eq_ignore_ascii_case(&bob.to_string())));

    // At t0 + 22m -> escalates to Level 3 (Schedule -> Carol paged!).
    let r2 = execute_pending_runs(deps.clone(), t0 + Duration::minutes(22), &|| false).await?;
    assert_eq!(r2.advanced, 1);
    assert!(dispatcher
        .sent()
        .iter()
        .any(|d| d.target_id.eq_ignore_ascii_case(&carol.to_string())));

    // At t0 + 33m -> policy repeat pass 1 pages Level 1 (Alice) again!
    let r3 = execute_pending_runs(deps.clone(), t0 + Duration::minutes(33), &|| false).await?;
    assert_eq!(r3.advanced, 1);
    let after_repeat = oncall_store
        .get_execution_log(&run.id)
        .await?
        .ok_or("missing run")?;
    assert_eq!(after_repeat.executed_policy_repeats, 1);
    assert_eq!(
        after_repeat.last_executed_escalation_rule_id.as_deref(),
        Some(rule_1.to_string().as_str())
    );

    // Once incident is acknowledged in PG, next tick ends the run cleanly without paging further.
    sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $2 WHERE "_id" = $1"#)
        .bind(inc_id)
        .bind(st_ack)
        .execute(&pool)
        .await?;
    let r4 = execute_pending_runs(deps.clone(), t0 + Duration::minutes(44), &|| false).await?;
    assert_eq!(r4.ended, 1);
    let done = oncall_store
        .get_execution_log(&run.id)
        .await?
        .ok_or("missing run")?;
    assert_eq!(done.status, OnCallDutyPolicyStatus::ExecutionCompleted);

    // A `Waiting` run wakes once `pagingStartsAt <= now` and pages Level 1!
    let wait_inc = Uuid::new_v4();
    seed_project_with_incident(
        &pool, &inc_store, project_id, wait_inc, st_created, st_ack, st_res, st_created, t0,
    )
    .await?;
    let wait_run_id = Uuid::new_v4();
    let wake_at = t0 + Duration::hours(2);
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
               "status", "statusMessage", "userNotificationEventType",
               "pagingStartsAt", "onCallPolicyExecutionRepeatCount",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, 'Waiting', 'Held for working hours', 'Incident Created', $5, 1, 1, 'System', $6, $6)"#,
    )
    .bind(wait_run_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(wait_inc)
    .bind(wake_at)
    .bind(t0)
    .execute(&pool)
    .await?;

    let w_early =
        execute_pending_runs(deps.clone(), wake_at - Duration::minutes(1), &|| false).await?;
    assert_eq!(w_early.advanced, 0);
    assert_eq!(w_early.skipped, 1);

    let w_due = execute_pending_runs(deps, wake_at + Duration::minutes(1), &|| false).await?;
    assert_eq!(w_due.advanced, 1);
    let woken = oncall_store
        .get_execution_log(&wait_run_id.to_string())
        .await?
        .ok_or("missing woken run")?;
    assert_eq!(woken.status, OnCallDutyPolicyStatus::Executing);
    assert_eq!(
        woken.last_executed_escalation_rule_id.as_deref(),
        Some(rule_1.to_string().as_str())
    );
    Ok(())
}

#[tokio::test]
async fn page_again_claims_clock_in_valkey_repaging_acknowledger_and_recovers_stale_claims(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let t0 = at(2026, 6, 1, 10, 0)?;
    let inc_store = PgIncidentsStore::new(pool.clone());
    let oncall_store = Arc::new(PgOnCallStore::new(pool.clone(), "enc-secret", None));
    let dispatcher = Arc::new(RecordingNotificationDispatcher::paging_through(
        oncall_store.clone(),
    ));
    let cache = RecordingCache::default();

    let project_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let st_created = Uuid::new_v4();
    let st_ack = Uuid::new_v4();
    let st_res = Uuid::new_v4();
    // Incident is currently ACKNOWLEDGED (not resolved!).
    seed_project_with_incident(
        &pool, &inc_store, project_id, inc_id, st_created, st_ack, st_res, st_ack, t0,
    )
    .await?;

    let acknowledger = Uuid::new_v4();
    let new_on_call = Uuid::new_v4();
    seed_user(&pool, acknowledger, "Alice Ack", "alice@example.com").await?;
    seed_user(&pool, new_on_call, "Bob Next", "bob@example.com").await?;
    seed_project_member(&pool, project_id, acknowledger).await?;
    seed_project_member(&pool, project_id, new_on_call).await?;

    let policy_id = Uuid::new_v4();
    oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: policy_id.to_string(),
            project_id: project_id.to_string(),
            name: "Checkout Escalation".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicy" SET "acknowledgementTimeoutInMinutes" = 15 WHERE "_id" = $1"#,
    )
    .bind(policy_id)
    .execute(&pool)
    .await?;

    let rule_1 = Uuid::new_v4();
    oncall_store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: rule_1.to_string(),
            project_id: project_id.to_string(),
            on_call_duty_policy_id: policy_id.to_string(),
            name: "Primary".to_string(),
            order: 1,
            escalate_after_in_minutes: 10,
            user_ids: vec![new_on_call.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;

    // Original run was acknowledged by `acknowledger`, clock started at t0.
    let orig_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
               "status", "statusMessage", "userNotificationEventType",
               "lastExecutedEscalationRuleId", "lastExecutedEscalationRuleOrder",
               "acknowledgedByUserId", "acknowledgedAt", "acknowledgementTimeoutStartedAt",
               "onCallPolicyExecutionRepeatCount",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, 'Execution Completed', 'Acknowledged', 'Incident Created',
                     $5, 1, $6, $7, $7, 1, 1, 'System', $7, $7)"#,
    )
    .bind(orig_run_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(inc_id)
    .bind(rule_1)
    .bind(acknowledger)
    .bind(t0)
    .execute(&pool)
    .await?;

    let msg_cfg = RunMessageConfig::default();
    let deps = PageAgainDeps {
        pool: &pool,
        cache: &cache,
        oncall_store: oncall_store.clone(),
        dispatcher: dispatcher.clone(),
        run_message_config: &msg_cfg,
    };

    // 1. Before 15m timeout (t0 + 10m) -> skipped, clock untouched!
    let early =
        page_again_after_ack_timeout(deps.clone(), t0 + Duration::minutes(10), &|| false).await?;
    assert_eq!(early.paged_again, 0);
    assert_eq!(early.skipped, 1);

    // 2. After 15m timeout (t0 + 20m) -> stops original clock, creates pageAgainNumber=1 run,
    // pages BOTH `new_on_call` (current on-call at rule_1) AND `acknowledger`, clears Valkey claim!
    let due =
        page_again_after_ack_timeout(deps.clone(), t0 + Duration::minutes(20), &|| false).await?;
    assert_eq!(due.paged_again, 1);
    assert!(pages_again_in_flight(&cache).await.is_empty());

    let orig_clock: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "acknowledgementTimeoutStartedAt" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(orig_run_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        orig_clock.is_none(),
        "original clock must be cleared atomically"
    );

    let page_again_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog"
           WHERE "onCallDutyPolicyId" = $1 AND "triggeredByIncidentId" = $2 AND "pageAgainNumber" = 1"#,
    )
    .bind(policy_id)
    .bind(inc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(page_again_count, 1);

    let sent = dispatcher.sent();
    assert!(
        sent.iter()
            .any(|d| d.target_id.eq_ignore_ascii_case(&new_on_call.to_string())),
        "current on-call responder must be paged: {sent:?}"
    );
    assert!(
        sent.iter()
            .any(|d| d.target_id.eq_ignore_ascii_case(&acknowledger.to_string())),
        "acknowledger must also be paged: {sent:?}"
    );

    // 3. Stale Valkey claim recovery (#8549/#8514): simulate a process that cleared the clock
    // and wrote a claim 6 minutes ago, then crashed before creating the new run.
    let crash_run_id = Uuid::new_v4();
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "status" = 'Execution Completed'
           WHERE "triggeredByIncidentId" = $1 AND "pageAgainNumber" = 1"#,
    )
    .bind(inc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
               "status", "statusMessage", "userNotificationEventType",
               "lastExecutedEscalationRuleId", "lastExecutedEscalationRuleOrder",
               "acknowledgedByUserId", "acknowledgedAt", "acknowledgementTimeoutStartedAt",
               "onCallPolicyExecutionRepeatCount",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, 'Execution Completed', 'Acknowledged', 'Incident Created',
                     $5, 1, $6, $7, NULL, 1, 1, 'System', $7, $7)"#,
    )
    .bind(crash_run_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(inc_id)
    .bind(rule_1)
    .bind(acknowledger)
    .bind(t0 + Duration::minutes(30))
    .execute(&pool)
    .await?;
    keep_page_again_claim(
        &cache,
        &crash_run_id.to_string(),
        &PageAgainClaim {
            claimed_at: t0 + Duration::minutes(46),
            clock_started_at: t0 + Duration::minutes(30),
            page_again_number: 2.0,
            start_at_rule_id: Some(rule_1.to_string()),
            acknowledged_by_user_id: Some(acknowledger.to_string()),
            minutes: 15.0,
            due_at: t0 + Duration::minutes(45),
            page_again_run_id: None,
        },
    )
    .await;

    let recovered =
        page_again_after_ack_timeout(deps.clone(), t0 + Duration::minutes(55), &|| false).await?;
    assert_eq!(recovered.recovered_claims, 1);
    assert_eq!(
        recovered.paged_again, 1,
        "restored clock must be paged again in the same tick"
    );

    // 4. Max pages-again cap (5): once 5 page-again runs exist, the clock stops cleanly.
    for n in 3..=ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
                   "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
                   "status", "statusMessage", "userNotificationEventType",
                   "pageAgainNumber", "onCallPolicyExecutionRepeatCount",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, 'Execution Completed', 'Done', 'Incident Created', $5, 1, 1, 'System', $6, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(policy_id)
        .bind(inc_id)
        .bind(i32::try_from(n).unwrap_or(5))
        .bind(t0 + Duration::hours(1))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "status" = 'Execution Completed'
           WHERE "triggeredByIncidentId" = $1"#,
    )
    .bind(inc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "acknowledgementTimeoutStartedAt" = $2 WHERE "_id" = $1"#,
    )
    .bind(orig_run_id)
    .bind(t0 + Duration::hours(1))
    .execute(&pool)
    .await?;
    let capped = page_again_after_ack_timeout(deps, t0 + Duration::hours(2), &|| false).await?;
    assert_eq!(capped.paged_again, 0);
    assert_eq!(capped.stopped, 1);
    Ok(())
}

#[tokio::test]
async fn live_workspace_message_refresh_updates_slack_and_teams_and_deduplicates_by_content_hash(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let t0 = at(2026, 6, 1, 10, 0)?;
    let inc_store = PgIncidentsStore::new(pool.clone());
    let oncall_store = Arc::new(PgOnCallStore::new(pool.clone(), "enc-secret", None));

    // Spin up a local mock HTTP server for BOTH Slack `chat.update` and Teams Bot Framework PUT.
    type RecordedCalls = Arc<Mutex<Vec<Value>>>;
    type MockState = (RecordedCalls, RecordedCalls);
    let slack_calls: RecordedCalls = Arc::new(Mutex::new(Vec::new()));
    let teams_calls: RecordedCalls = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route(
            "/chat.update",
            post(
                |AxumState((slack, _)): AxumState<MockState>, Json(body): Json<Value>| async move {
                    slack.lock().push(body);
                    Json(json!({ "ok": true }))
                },
            ),
        )
        .route(
            "/v3/conversations/{channel}/activities/{activity}",
            put(
                |AxumState((_, teams)): AxumState<MockState>, Json(body): Json<Value>| async move {
                    teams.lock().push(body);
                    Json(json!({ "id": "updated" }))
                },
            ),
        )
        .with_state((Arc::clone(&slack_calls), Arc::clone(&teams_calls)));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base_url = format!("http://{addr}");

    // Seed project, incident, policy, user, execution log, workspace auth tokens, and kept live messages.
    let project_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let st_created = Uuid::new_v4();
    let st_ack = Uuid::new_v4();
    let st_res = Uuid::new_v4();
    seed_project_with_incident(
        &pool, &inc_store, project_id, inc_id, st_created, st_ack, st_res, st_created, t0,
    )
    .await?;

    let alice = Uuid::new_v4();
    seed_user(&pool, alice, "Alice Responder", "alice@example.com").await?;

    let policy_id = Uuid::new_v4();
    oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: policy_id.to_string(),
            project_id: project_id.to_string(),
            name: "Checkout Policy".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;

    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
               "status", "statusMessage", "userNotificationEventType",
               "onCallPolicyExecutionRepeatCount",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, 'Executing', 'Paging Level 1', 'Incident Created', 1, 1, 'System', $5, $5)"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(inc_id)
    .bind(t0)
    .execute(&pool)
    .await?;

    for (ws_type, token) in [
        ("Slack", "xoxb-test-token"),
        ("MicrosoftTeams", "teams-bot-token"),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken" (
                   "_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, 'ws-1', $4, '{}'::jsonb, 1, 'System', now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ws_type)
        .bind(token)
        .execute(&pool)
        .await?;
    }

    let msg_key = message_key_for_run(run_id);
    for (ws_type, channel, msg_id) in [
        ("Slack", "C12345", "1700000000.000100"),
        ("MicrosoftTeams", "19:conv@thread.tacv2", "act-99"),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceLiveMessage" (
                   "_id", "projectId", "workspaceType", "channelId", "messageId",
                   "messageKey", "destinationType",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, $6, 'Channel', 1, 'System', now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ws_type)
        .bind(channel)
        .bind(msg_id)
        .bind(&msg_key)
        .execute(&pool)
        .await?;
    }

    let cfg = RunMessageConfig {
        slack_api_base_url: base_url.clone(),
        enforce_slack_hosts: false,
        teams_service_url_override: Some(base_url.clone()),
        encryption_secret: "enc-secret".to_string(),
        previous_encryption_secret: None,
    };
    let messaging = OnCallWorkspaceMessaging::new(pool.clone(), cfg);

    // 1. Initial refresh edits BOTH Slack and Teams live messages!
    let first = messaging.refresh_now(run_id).await?;
    assert_eq!(first.updated, 2);
    assert_eq!(first.unchanged, 0);
    assert_eq!(first.failed, 0);
    {
        let sc = slack_calls.lock();
        assert_eq!(sc.len(), 1);
        assert_eq!(sc[0]["channel"], "C12345");
        assert_eq!(sc[0]["ts"], "1700000000.000100");
        assert!(
            sc[0]["text"]
                .as_str()
                .unwrap_or("")
                .contains("Checkout Policy is paging for Incident INC-42"),
            "{}",
            sc[0]
        );
    }
    {
        let tc = teams_calls.lock();
        assert_eq!(tc.len(), 1);
        assert!(
            tc[0]["text"]
                .as_str()
                .unwrap_or("")
                .contains("Checkout Policy is paging for Incident INC-42"),
            "{}",
            tc[0]
        );
        assert_eq!(
            tc[0]["attachments"][0]["contentType"],
            "application/vnd.microsoft.card.adaptive"
        );
    }

    // 2. Immediate second refresh sees identical contentHash -> 0 HTTP requests!
    let second = messaging.refresh_now(run_id).await?;
    assert_eq!(second.updated, 0);
    assert_eq!(second.unchanged, 2);
    assert_eq!(slack_calls.lock().len(), 1);
    assert_eq!(teams_calls.lock().len(), 1);

    // 3. Acknowledge run and invoke the `WorkspaceMessaging` trait's coalesced background refresh!
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Execution Completed', "acknowledgedByUserId" = $2, "acknowledgedAt" = now()
           WHERE "_id" = $1"#,
    )
    .bind(run_id)
    .bind(alice)
    .execute(&pool)
    .await?;

    let trait_ref: &dyn WorkspaceMessaging = &messaging;
    trait_ref.refresh_on_call_policy_run_message(&run_id.to_string());
    // Wait briefly for the spawned background edit to land on our localhost mock.
    for _ in 0..40 {
        if slack_calls.lock().len() >= 2 && teams_calls.lock().len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(slack_calls.lock().len(), 2);
    assert_eq!(teams_calls.lock().len(), 2);
    assert!(
        slack_calls.lock()[1]["text"]
            .as_str()
            .unwrap_or("")
            .contains("Alice Responder acknowledged Incident INC-42"),
        "{:?}",
        slack_calls.lock()[1]
    );

    // 4. A Teams live message whose stored Bot Framework address is not a Microsoft Teams host is
    //    not sent the bot's token (Node's `MicrosoftTeamsServiceUrl.resolve`).
    sqlx::query(
        r#"INSERT INTO "WorkspaceLiveMessage" (
               "_id", "projectId", "workspaceType", "channelId", "messageId",
               "messageKey", "destinationType", "messageData",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'MicrosoftTeams', '19:other@thread.tacv2', 'act-100', $3, 'Channel',
                     jsonb_build_object('serviceUrl', $4::text), 1, 'System', now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(&msg_key)
    .bind(&base_url)
    .execute(&pool)
    .await?;
    let stored_address_only = OnCallWorkspaceMessaging::new(
        pool.clone(),
        RunMessageConfig {
            slack_api_base_url: base_url.clone(),
            enforce_slack_hosts: false,
            teams_service_url_override: None,
            encryption_secret: "enc-secret".to_string(),
            previous_encryption_secret: None,
        },
    );
    let refused = stored_address_only.refresh_now(run_id).await?;
    assert_eq!(refused.failed, 1);
    assert_eq!(teams_calls.lock().len(), 2);

    server_handle.abort();
    Ok(())
}

#[tokio::test]
async fn live_valkey_in_flight_level_and_page_again_claims_roundtrip_and_cleanup() -> TestResult {
    let url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(u) if !u.trim().is_empty() => u,
        _ => return Ok(()),
    };
    let valkey = ValkeyCacheBackend::connect(&url).await?;
    let t0 = at(2026, 6, 1, 10, 0)?;
    let run_id = format!("test-14051-{}", Uuid::new_v4());

    // Roundtrip LevelInFlight against real Valkey, then delete our test key!
    let level = LevelInFlight {
        rule_id: Uuid::new_v4().to_string(),
        started_at: t0,
        heartbeat_at: t0,
        stopped: false,
        first_user_ids: Vec::new(),
        scheduled_send: None,
        page_start: None,
        page_again: None,
    };
    keep_level_in_flight(&valkey, &run_id, &level).await;
    let read_back = level_in_flight(&valkey, &run_id).await;
    assert_eq!(read_back.as_ref(), Some(&level));
    forget_level_in_flight(&valkey, &run_id).await;
    assert!(level_in_flight(&valkey, &run_id).await.is_none());

    // Verify PageAgainClaim roundtrip & removal under our unique run_id (leaving any other keys intact).
    let claim = PageAgainClaim {
        claimed_at: t0,
        clock_started_at: t0 - Duration::minutes(15),
        page_again_number: 1.0,
        start_at_rule_id: None,
        acknowledged_by_user_id: None,
        minutes: 15.0,
        due_at: t0,
        page_again_run_id: None,
    };
    keep_page_again_claim(&valkey, &run_id, &claim).await;
    let all = pages_again_in_flight(&valkey).await;
    assert!(all.iter().any(|(id, c)| id == &run_id && c == &claim));
    forget_page_again_claim(&valkey, &run_id).await;
    let after = pages_again_in_flight(&valkey).await;
    assert!(!after.iter().any(|(id, _)| id == &run_id));
    let _ = valkey
        .delete(&format!("on-call-levels-in-flight-{run_id}"))
        .await;
    Ok(())
}
