//! Live PostgreSQL concurrency regression tests for #16089 (CLOUD-05):
//! 1. Atomic CAS `claim_waiting_execution` in `wake_waiting_execution` (concurrent wakes,
//!    concurrent acknowledge, and concurrent transition to `Ended`).
//! 2. `AlertIncidentRule` with `groupAlertsIntoExistingIncident = true` under 8 parallel alerts
//!    holding its lock across `PgService::create_with` (exact 1 incident, 8 links).
//! 3. Episode auto-resolve (`auto_resolve_episodes`) racing against concurrent episode grouping
//!    adding a new active alert (unified lock namespaces held across `PgService` timeline write;
//!    an episode never ends resolved while holding an unresolved active alert).
//! 4. Concurrent grouping of the same incident under `limitIncidentsToOneEpisode = true`
//!    (single-episode check held inside the locked critical section).
//! 5. More alerts at the same moment than the pool has connections: no lock holds one, so all of
//!    them get their state and join the one episode.

use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::domain_jobs::auto_resolve_episodes;
use ou_domain_incidents::escalation::{
    EscalationEngine, ExecutionLogRecord, OnCallDutyPolicyStatus, TriggeredRecordKind,
};
use ou_domain_incidents::grouping::{group_record_in_postgres_with_options, GroupingOutcome};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::rules::{evaluate_alert_incident_rules, AlertIncidentRuleResult};
use ou_domain_incidents::state::{
    EpisodeKind, EscalationRuleRecord, ManualClock, OnCallPolicyRecord, OnCallStore,
    RecordingNotificationDispatcher,
};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::Arc;
use tokio::sync::Barrier;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TEST_SECRET: &str = "concurrency-locks-pg-secret";

fn build_service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    let base_deps = ModelHookDeps::default().with_postgres(pool.clone());
    register_base_model_hooks(&mut hooks, &base_deps)?;
    let inc_deps = IncidentsHookDeps::new(false)
        .with_postgres(pool.clone())
        .with_encryption_secret(TEST_SECRET);
    register_model_hooks(&mut hooks, &inc_deps)?;
    ou_domain_core::monitor_status_hooks::register_monitor_status_hooks(
        &mut hooks,
        Arc::new(LocalCacheBackend::new(1_000)),
        ou_model_hooks::DashboardUrl::new(false, "localhost"),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: TEST_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

async fn seed_base_project(
    pool: &PgPool,
) -> TestResult<(Uuid, Uuid, Uuid, Uuid, Uuid, Uuid, Uuid)> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let inc_created = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_created = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'RaceCo', $2)"#,
    )
    .bind(project_id)
    .bind(format!("raceco-{}", project_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug") VALUES ($1, 1, 'Ada', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("ada-{}@example.com", user_id.simple()))
    .bind(format!("ada-{}", user_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'SRE', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("sre-{}", team_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, true)"#,
    )
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1, true, false)"#,
    )
    .bind(inc_created)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $2, 'Resolved', 'resolved', '#00ff00', 3, false, true)"#,
    )
    .bind(inc_resolved)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev 1', 'sev-1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $2, 'Created', '#ff0000', 1, true, false)"#,
    )
    .bind(alert_created)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS "ou_jobs" (
               "id" BIGSERIAL PRIMARY KEY NOT NULL,
               "queue" VARCHAR(100) NOT NULL,
               "payload" JSONB NOT NULL,
               "status" VARCHAR(32) NOT NULL DEFAULT 'queued',
               "priority" INT4 NOT NULL DEFAULT 0,
               "attempts" INT4 NOT NULL DEFAULT 0,
               "max_attempts" INT4 NOT NULL DEFAULT 5,
               "idempotency_key" VARCHAR(200) NULL,
               "available_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
               "locked_by" VARCHAR(128) NULL,
               "lease_expires_at" TIMESTAMPTZ NULL,
               "last_error" TEXT NULL,
               "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
               "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
           )"#,
    )
    .execute(pool)
    .await?;
    Ok((
        project_id,
        user_id,
        inc_created,
        inc_resolved,
        inc_sev,
        alert_created,
        team_id,
    ))
}

#[tokio::test]
async fn wake_waiting_execution_is_atomic_against_concurrent_wake_and_acknowledge() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    let (project_id, user_id, inc_created, _inc_resolved, inc_sev, _alert_created, _team_id) =
        seed_base_project(pool).await?;

    let policy_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "incidentNumber", "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Wake CAS test', $3, 1, $4, $5)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("wake-cas-{}", incident_id.simple()))
    .bind(inc_created)
    .bind(inc_sev)
    .execute(pool)
    .await?;

    let store: Arc<dyn OnCallStore> = Arc::new(PgOnCallStore::new(pool.clone(), TEST_SECRET, None));
    store
        .upsert_policy(OnCallPolicyRecord {
            id: policy_id.to_string(),
            project_id: project_id.to_string(),
            name: "Primary".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: rule_id.to_string(),
            project_id: project_id.to_string(),
            on_call_duty_policy_id: policy_id.to_string(),
            name: "Level 1".to_string(),
            order: 1,
            escalate_after_in_minutes: 30,
            user_ids: vec![user_id.to_string()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;

    let now = Utc::now();
    let log_id = Uuid::new_v4();
    store
        .upsert_execution_log(ExecutionLogRecord {
            id: log_id.to_string(),
            project_id: project_id.to_string(),
            on_call_duty_policy_id: policy_id.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: incident_id.to_string(),
            trigger_title: "Wake CAS test".to_string(),
            status: OnCallDutyPolicyStatus::Waiting,
            status_message: "Waiting for on-call hours.".to_string(),
            last_executed_escalation_rule_order: 0,
            last_executed_escalation_rule_id: None,
            last_escalation_rule_executed_at: None,
            execute_next_escalation_rule_in_minutes: 0,
            executed_policy_repeats: 0,
            wait_until: Some(now - Duration::seconds(5)),
            acknowledged_by_user_id: None,
            acknowledged_at: None,
            created_at: now - Duration::minutes(1),
            is_test_page: false,
            test_page_record_kind: None,
            test_page_severity_id: None,
            started_by_user_id: None,
            walks_escalation: true,
            is_observer_page: false,
            triggered_by_workflow_id: None,
            triggered_by_workflow_name: None,
            triggered_by_user_id: None,
            page_again_number: 0,
            passed_on_user_ids: Vec::new(),
            user_notification_event_count: 0,
        })
        .await?;

    // 1. Fire 8 concurrent `wake_waiting_execution` calls against Postgres behind a barrier.
    let dispatcher = Arc::new(RecordingNotificationDispatcher::default());
    let clock = Arc::new(ManualClock::new(now));
    let engine = Arc::new(EscalationEngine::new(
        Arc::clone(&store),
        dispatcher.clone(),
        clock.clone(),
    ));
    let barrier = Arc::new(Barrier::new(8));
    let mut handles = Vec::with_capacity(8);
    for _ in 0..8 {
        let eng = Arc::clone(&engine);
        let b = Arc::clone(&barrier);
        let lid = log_id.to_string();
        handles.push(tokio::spawn(async move {
            b.wait().await;
            eng.wake_waiting_execution(&lid).await
        }));
    }
    let mut claimed_count = 0usize;
    for handle in handles {
        let outcome = handle.await??;
        if outcome.claimed {
            claimed_count += 1;
        }
    }
    assert_eq!(
        claimed_count, 1,
        "exactly one concurrent wake_waiting_execution caller must win the Waiting -> Executing CAS"
    );
    assert_eq!(
        dispatcher.sent().len(),
        1,
        "level 1 must page exactly once across 8 concurrent wake_waiting_execution callers"
    );

    // 2. Concurrent transition to Acknowledged or Ended must NEVER be overwritten back to Executing.
    let acked_log_id = Uuid::new_v4();
    store
        .upsert_execution_log(ExecutionLogRecord {
            id: acked_log_id.to_string(),
            project_id: project_id.to_string(),
            on_call_duty_policy_id: policy_id.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: incident_id.to_string(),
            trigger_title: "Ack race".to_string(),
            status: OnCallDutyPolicyStatus::Waiting,
            status_message: "Waiting for on-call hours.".to_string(),
            last_executed_escalation_rule_order: 0,
            last_executed_escalation_rule_id: None,
            last_escalation_rule_executed_at: None,
            execute_next_escalation_rule_in_minutes: 0,
            executed_policy_repeats: 0,
            wait_until: Some(now - Duration::seconds(5)),
            acknowledged_by_user_id: None,
            acknowledged_at: None,
            created_at: now - Duration::minutes(1),
            is_test_page: false,
            test_page_record_kind: None,
            test_page_severity_id: None,
            started_by_user_id: None,
            walks_escalation: true,
            is_observer_page: false,
            triggered_by_workflow_id: None,
            triggered_by_workflow_name: None,
            triggered_by_user_id: None,
            page_again_number: 0,
            passed_on_user_ids: Vec::new(),
            user_notification_event_count: 0,
        })
        .await?;

    // Acknowledge before claiming -> CAS must return false and status stays Execution Completed.
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
              SET "status" = 'Execution Completed', "acknowledgedAt" = NOW(), "acknowledgedByUserId" = $2
            WHERE "_id" = $1"#,
    )
    .bind(acked_log_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    assert!(
        !store
            .claim_waiting_execution(&acked_log_id.to_string(), now, "Should not claim")
            .await?
    );
    let after_ack = engine
        .wake_waiting_execution(&acked_log_id.to_string())
        .await?;
    assert!(!after_ack.claimed);
    assert_eq!(after_ack.status, OnCallDutyPolicyStatus::ExecutionCompleted);

    // Completed without acknowledgedAt (e.g., incident resolved while waiting) must ALSO never revert.
    let ended_log_id = Uuid::new_v4();
    store
        .upsert_execution_log(ExecutionLogRecord {
            id: ended_log_id.to_string(),
            project_id: project_id.to_string(),
            on_call_duty_policy_id: policy_id.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: incident_id.to_string(),
            trigger_title: "Ended race".to_string(),
            status: OnCallDutyPolicyStatus::Waiting,
            status_message: "Waiting for on-call hours.".to_string(),
            last_executed_escalation_rule_order: 0,
            last_executed_escalation_rule_id: None,
            last_escalation_rule_executed_at: None,
            execute_next_escalation_rule_in_minutes: 0,
            executed_policy_repeats: 0,
            wait_until: Some(now - Duration::seconds(5)),
            acknowledged_by_user_id: None,
            acknowledged_at: None,
            created_at: now - Duration::minutes(1),
            is_test_page: false,
            test_page_record_kind: None,
            test_page_severity_id: None,
            started_by_user_id: None,
            walks_escalation: true,
            is_observer_page: false,
            triggered_by_workflow_id: None,
            triggered_by_workflow_name: None,
            triggered_by_user_id: None,
            page_again_number: 0,
            passed_on_user_ids: Vec::new(),
            user_notification_event_count: 0,
        })
        .await?;
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "status" = 'Execution Completed - No One Notified' WHERE "_id" = $1"#,
    )
    .bind(ended_log_id)
    .execute(pool)
    .await?;
    assert!(
        !store
            .claim_waiting_execution(&ended_log_id.to_string(), now, "Should not claim")
            .await?
    );
    let after_end = engine
        .wake_waiting_execution(&ended_log_id.to_string())
        .await?;
    assert!(!after_end.claimed);
    assert_eq!(
        after_end.status,
        OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified
    );
    assert_eq!(
        dispatcher.sent().len(),
        1,
        "neither acknowledged nor ended runs may dispatch pages"
    );

    Ok(())
}

#[tokio::test]
async fn parallel_alerts_with_group_into_existing_incident_create_exactly_one_incident(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    let (project_id, _user_id, _inc_created, _inc_resolved, inc_sev, alert_created, _team_id) =
        seed_base_project(pool).await?;
    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(pool)
    .await?;

    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertIncidentRule" (
               "_id", "version", "projectId", "name", "order", "isEnabled",
               "declareAfterInMinutes", "incidentSeverityId",
               "groupAlertsIntoExistingIncident", "groupByAlertTitle",
               "enableGroupingTimeWindow", "groupingTimeWindowMinutes"
           ) VALUES ($1, 1, $2, 'Group 500s', 1, true, 0, $3, true, true, true, 60)"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .bind(inc_sev)
    .execute(pool)
    .await?;

    let mut alert_ids = Vec::with_capacity(8);
    for idx in 1..=8i32 {
        let aid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumber", "currentAlertStateId", "alertSeverityId")
               VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
        )
        .bind(aid)
        .bind(project_id)
        .bind(format!("API 500 on node {idx}"))
        .bind(idx)
        .bind(alert_created)
        .bind(alert_sev)
        .execute(pool)
        .await?;
        alert_ids.push(aid);
    }

    let service = Arc::new(build_service(pool)?);
    let barrier = Arc::new(Barrier::new(8));
    let now = Utc::now();
    let mut handles = Vec::with_capacity(8);
    for aid in alert_ids {
        let p = pool.clone();
        let svc = Arc::clone(&service);
        let b = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            b.wait().await;
            let dashboard_url = ou_model_hooks::DashboardUrl::default();
            evaluate_alert_incident_rules(
                &p,
                &svc,
                TEST_SECRET,
                &dashboard_url,
                project_id,
                aid,
                now,
            )
            .await
        }));
    }

    let mut declared = Vec::new();
    let mut linked = Vec::new();
    for handle in handles {
        match handle.await?? {
            AlertIncidentRuleResult::DeclaredIncident(id) => declared.push(id),
            AlertIncidentRuleResult::LinkedToExistingIncident(id) => linked.push(id),
            other => return Err(format!("unexpected rule result: {other:?}").into()),
        }
    }

    assert_eq!(
        declared.len(),
        1,
        "8 concurrent matching alerts must declare exactly 1 incident, got {declared:?}"
    );
    assert_eq!(
        linked.len(),
        7,
        "the other 7 alerts must link to that incident"
    );
    let expected_inc_id = declared[0];
    for id in &linked {
        assert_eq!(*id, expected_inc_id);
    }

    let incident_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Incident" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    let link_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentAlert" WHERE "projectId" = $1 AND "incidentId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(expected_inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(incident_count, 1);
    assert_eq!(link_count, 8);
    Ok(())
}

#[tokio::test]
async fn episode_auto_resolve_racing_with_new_active_alert_never_strands_active_member(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    let (project_id, _user_id, _inc_created, _inc_resolved, _inc_sev, alert_created, _team_id) =
        seed_base_project(pool).await?;
    let alert_resolved = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $2, 'Resolved', '#00ff00', 3, false, true)"#,
    )
    .bind(alert_resolved)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(pool)
    .await?;

    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertGroupingRule" (
               "_id", "version", "projectId", "name", "priority", "isEnabled",
               "groupByAlertTitle", "enableTimeWindow", "timeWindowMinutes",
               "enableResolveDelay", "resolveDelayMinutes", "enableReopenWindow"
           ) VALUES ($1, 1, $2, 'Race rule', 1, true, true, true, 60, false, 0, false)"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    let service = Arc::new(build_service(pool)?);
    let deps = Arc::new(ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(10_000)),
    ));

    // Run 6 back-to-back races between auto_resolve_episodes and grouping a new active alert.
    // Use alphabetic tags because `EpisodeGroupingKey::normalize_title` collapses digits to 'X'.
    let tags = ["alpha", "bravo", "charlie", "delta", "echo", "foxtrot"];
    for (iter_idx, tag) in tags.iter().enumerate() {
        let iter = i32::try_from(iter_idx).unwrap_or(0);
        let title_base = format!("Disk full {tag}");
        let alert1 = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumber", "currentAlertStateId", "alertSeverityId")
               VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
        )
        .bind(alert1)
        .bind(project_id)
        .bind(format!("{title_base} 1"))
        .bind(iter * 10 + 1)
        .bind(alert_created)
        .bind(alert_sev)
        .execute(pool)
        .await?;

        let (outcome1, _) = group_record_in_postgres_with_options(
            &service,
            pool,
            TEST_SECRET,
            EpisodeKind::Alert,
            project_id,
            alert1,
        )
        .await?;
        let GroupingOutcome::CreatedEpisode { episode_id, .. } = outcome1 else {
            return Err(format!("expected CreatedEpisode, got {outcome1:?}").into());
        };
        let ep1_id = Uuid::parse_str(&episode_id)?;

        // Mark alert1 resolved so ep1 is eligible for auto_resolve_episodes right now.
        sqlx::query(r#"UPDATE "Alert" SET "currentAlertStateId" = $2 WHERE "_id" = $1"#)
            .bind(alert1)
            .bind(alert_resolved)
            .execute(pool)
            .await?;

        // Insert active alert2 matching the exact same grouping key.
        let alert2 = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumber", "currentAlertStateId", "alertSeverityId")
               VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
        )
        .bind(alert2)
        .bind(project_id)
        .bind(format!("{title_base} 2"))
        .bind(iter * 10 + 2)
        .bind(alert_created)
        .bind(alert_sev)
        .execute(pool)
        .await?;

        let barrier = Arc::new(Barrier::new(2));
        let b1 = Arc::clone(&barrier);
        let d1 = Arc::clone(&deps);
        let resolve_task = tokio::spawn(async move {
            b1.wait().await;
            let deadline = JobDeadline::with_timeout(std::time::Duration::from_secs(30));
            auto_resolve_episodes(&d1, &deadline, false).await
        });

        let b2 = Arc::clone(&barrier);
        let svc2 = Arc::clone(&service);
        let p2 = pool.clone();
        let group_task = tokio::spawn(async move {
            b2.wait().await;
            group_record_in_postgres_with_options(
                &svc2,
                &p2,
                TEST_SECRET,
                EpisodeKind::Alert,
                project_id,
                alert2,
            )
            .await
        });

        let _ = resolve_task.await??;
        let (outcome2, _) = group_task.await??;
        let ep2_id = match outcome2 {
            GroupingOutcome::AddedToExistingEpisode { episode_id, .. }
            | GroupingOutcome::CreatedEpisode { episode_id, .. }
            | GroupingOutcome::ReopenedEpisode { episode_id, .. } => Uuid::parse_str(&episode_id)?,
            other => return Err(format!("unexpected grouping outcome: {other:?}").into()),
        };

        // Invariant: the episode holding the active unresolved alert2 MUST NOT be resolved!
        let (ep2_state, ep2_resolved_at): (Uuid, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
            r#"SELECT "currentAlertStateId", "resolvedAt" FROM "AlertEpisode" WHERE "_id" = $1"#,
        )
        .bind(ep2_id)
        .fetch_one(pool)
        .await?;
        assert_ne!(
            ep2_state, alert_resolved,
            "iteration {iter}: episode holding active alert2 must never be in Resolved state (ep1={ep1_id}, ep2={ep2_id})"
        );
        assert!(
            ep2_resolved_at.is_none(),
            "iteration {iter}: episode holding active alert2 must have resolvedAt IS NULL"
        );
    }

    Ok(())
}

#[tokio::test]
async fn concurrent_grouping_of_same_record_respects_limit_to_one_episode() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let pool = &pool;
    let (project_id, _user_id, inc_created, _inc_resolved, inc_sev, _alert_created, _team_id) =
        seed_base_project(pool).await?;

    sqlx::query(r#"UPDATE "Project" SET "limitIncidentsToOneEpisode" = true WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(pool)
        .await?;

    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentGroupingRule" (
               "_id", "version", "projectId", "name", "priority", "isEnabled",
               "enableTimeWindow", "timeWindowMinutes"
           ) VALUES ($1, 1, $2, 'Limit one', 1, true, true, 60)"#,
    )
    .bind(rule_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "incidentNumber", "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Single-episode incident', $3, 1, $4, $5)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(format!("single-ep-{}", inc_id.simple()))
    .bind(inc_created)
    .bind(inc_sev)
    .execute(pool)
    .await?;

    let service = Arc::new(build_service(pool)?);
    let barrier = Arc::new(Barrier::new(6));
    let mut handles = Vec::with_capacity(6);
    for _ in 0..6 {
        let svc = Arc::clone(&service);
        let p = pool.clone();
        let b = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            b.wait().await;
            group_record_in_postgres_with_options(
                &svc,
                &p,
                TEST_SECRET,
                EpisodeKind::Incident,
                project_id,
                inc_id,
            )
            .await
        }));
    }

    let mut episode_ids = std::collections::HashSet::new();
    for handle in handles {
        let (outcome, _) = handle.await??;
        match outcome {
            GroupingOutcome::CreatedEpisode { episode_id, .. }
            | GroupingOutcome::AddedToExistingEpisode { episode_id, .. } => {
                episode_ids.insert(episode_id);
            }
            other => return Err(format!("unexpected outcome: {other:?}").into()),
        }
    }

    assert_eq!(
        episode_ids.len(),
        1,
        "all 6 concurrent grouping calls for the same incident must converge on 1 episode"
    );
    let ep_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentEpisode" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    let member_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentEpisodeMember" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(ep_count, 1);
    assert_eq!(member_count, 1);
    Ok(())
}

/// An outage: every monitor of a data center opens its alert in the same moment.
#[tokio::test]
async fn more_alerts_at_once_than_the_pool_has_connections_are_all_grouped() -> TestResult {
    const ALERTS: usize = 40;
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, ..) = seed_base_project(&pool).await?;
    let severity = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1)"#,
    )
    .bind(severity)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertGroupingRule" (
               "_id", "version", "projectId", "name", "priority", "isEnabled",
               "enableTimeWindow", "timeWindowMinutes"
           ) VALUES ($1, 1, $2, 'All', 1, true, true, 60)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    let few = PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .connect_with(pool.connect_options().as_ref().clone())
        .await?;
    let service = Arc::new(build_service(&few)?);
    let table = find_table("Alert").ok_or("no Alert table")?;
    let at_once = Arc::new(Barrier::new(ALERTS));
    let creates = (0..ALERTS).map(|number| {
        let (service, at_once) = (Arc::clone(&service), Arc::clone(&at_once));
        tokio::spawn(async move {
            let Value::Object(alert) = json!({
                "projectId": project_id,
                "title": format!("Host {number} is down"),
                "alertSeverityId": severity,
            }) else {
                return Ok(());
            };
            at_once.wait().await;
            let root = InteractionProps::root();
            service
                .create(table, alert, &root, Vec::new())
                .await
                .map(|_| ())
        })
    });
    for create in creates.collect::<Vec<_>>() {
        create.await??;
    }

    let count = |sql: &'static str| {
        let few = few.clone();
        async move {
            sqlx::query_scalar::<_, i64>(sql)
                .bind(project_id)
                .fetch_one(&few)
                .await
        }
    };
    let all = i64::try_from(ALERTS)?;
    let in_a_state = count(
        r#"SELECT COUNT(DISTINCT "alertId") FROM "AlertStateTimeline" WHERE "projectId" = $1"#,
    );
    assert_eq!(in_a_state.await?, all);
    let grouped = count(
        r#"SELECT COUNT(DISTINCT "alertId") FROM "AlertEpisodeMember" WHERE "projectId" = $1"#,
    );
    assert_eq!(grouped.await?, all);
    let episodes = count(r#"SELECT COUNT(*) FROM "AlertEpisode" WHERE "projectId" = $1"#);
    assert_eq!(episodes.await?, 1);
    few.close().await;
    Ok(())
}
