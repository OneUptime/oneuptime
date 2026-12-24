//! Wave 5 live PostgreSQL integration tests for `#16204`:
//! - `rules/{mod.rs, alert_incident.rs, sla_reminders.rs}` (`matches_rule` structured criteria &
//!   legacy filters, `evaluate_alert_incident_rules` across NoRuleMatched/Resolved/Waiting/
//!   DeclaredIncident/LinkedToExistingIncident/AlreadyLinked, `start_sla_for_incident`,
//!   `on_incident_state_changed_sla`, `recalculate_sla_for_incident`, `find_matching_reminder_rule`,
//!   `refresh_reminder_schedule`, `refresh_open_records_for_reminder_rule`).
//! - `hooks/lifecycle/{mod.rs, model_hooks.rs}`, `hooks/postmortem_hooks.rs`,
//!   `hooks/oncall/{schedules_and_holidays.rs, mod.rs}`, `hooks/feeds.rs`.
//! - `pg/incidents/who_told_ai.rs` (all 8 `WhoWasToldEntry` channels, `AffectedResourceEntry`,
//!   `MonitorSummary`, `StatusPageSummary`), `subscriber_audience.rs` (all exclusion reasons +
//!   active subscriber counts + draft/incident validation).
//! - `live_ai.rs` (`LiveAiDraftProvider` with mock `ProjectLlm` across all 5 `DraftKind`s,
//!   single-part & multi-part `summarize_call_transcript`, `start_code_task` validation + happy
//!   path), `call_transcripts/removal.rs` (`calls_with_transcripts`, `remove_by_person`,
//!   `take_back_deleted_call`, `remove_for_removed_sign_ins`).
//! - `monitor_pause.rs` (multi-incident severity precedence, maintenance hold & release,
//!   `sync_monitors`, `give_monitors_back`), `grouping/{pg_helpers.rs, pg_grouping.rs}`
//!   (Alert grouping with all groupBy flags + flapping detection + Incident grouping).

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_base_api::InMemoryAuthResolver;
use ou_db_pg::metadata::find_table;
use ou_db_pg::workspace_messaging::NotPortedWorkspaceMessaging;
use ou_db_pg::{
    CreateBy, DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_incidents::call_transcripts::providers::TranscriptProviders;
use ou_domain_incidents::call_transcripts::removal::calls_with_transcripts;
use ou_domain_incidents::call_transcripts::{
    CallTranscriptParts, CallTranscripts, ConnectionToken, ConnectionTokens, TokenError,
    PROVIDER_SOURCE,
};
use ou_domain_incidents::draft_prompts::NoteAudience;
use ou_domain_incidents::grouping::{group_record_in_postgres_with_options, GroupingOutcome};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::live_ai::LiveAiDraftProvider;
use ou_domain_incidents::monitor_pause::{
    apply_monitors_on_incident_create, give_monitors_back, hold_monitors_in_maintenance,
    release_monitors_on_incident_resolve, release_monitors_on_maintenance_end, sync_monitors,
    LetGo,
};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::rules::{
    draft_rule_subject, evaluate_alert_incident_rules, find_matching_reminder_rule,
    load_rule_subject, matches_rule, on_incident_state_changed_sla, recalculate_sla_for_incident,
    refresh_open_records_for_reminder_rule, refresh_reminder_schedule, start_sla_for_incident,
    AlertIncidentRuleResult, DraftRuleRecord, LegacyRuleFilter, MonitorRuleInfo,
    ReminderRecordKind, RuleRecordKind, RuleSubject,
};
use ou_domain_incidents::state::{
    AffectedResourceEntry, AiDraftProvider, DraftKind, DraftRequest, EpisodeKind,
    IncidentsDomainState, IncidentsSharedParts, IncidentsStore, ManualClock, MonitorSummary,
    RecordingNotificationDispatcher, ReferenceAiDraftProvider, ReferenceTranscriptProvider,
    StatusPageSummary, WhoWasToldEntry,
};
use ou_domain_incidents::subscriber_audience::{
    build_subscriber_audience, parse_subscriber_audience_request,
    SubscriberAudienceExclusionReason, SubscriberAudienceRequest,
};
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "wave5-test-secret-0123456789abcdef";

fn build_hooked_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    let mut registry = PgHookRegistry::new();
    register_base_model_hooks(&mut registry, &ModelHookDeps::default())?;
    let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
    register_model_hooks(&mut registry, &deps)?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    )))
}

struct BaseEnv {
    project_id: Uuid,
    user_id: Uuid,
    user2_id: Uuid,
    team_id: Uuid,
    inc_created: Uuid,
    inc_acked: Uuid,
    inc_resolved: Uuid,
    inc_sev1: Uuid,
    alert_created: Uuid,
    alert_resolved: Uuid,
    alert_sev: Uuid,
    mon_down: Uuid,
    mon_degraded: Uuid,
    mon_maint: Uuid,
    monitor_id: Uuid,
    label_id: Uuid,
}

async fn seed_env(pool: &PgPool) -> TestResult<BaseEnv> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let user2_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let inc_created = Uuid::new_v4();
    let inc_acked = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let inc_sev1 = Uuid::new_v4();
    let inc_sev2 = Uuid::new_v4();
    let alert_created = Uuid::new_v4();
    let alert_acked = Uuid::new_v4();
    let alert_resolved = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let mon_op = Uuid::new_v4();
    let mon_down = Uuid::new_v4();
    let mon_degraded = Uuid::new_v4();
    let mon_maint = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderSubscriptionSeats")
           VALUES ($1, 1, 'Wave5 Proj', $2, 10)"#,
    )
    .bind(project_id)
    .bind(format!("w5-{}", &project_id.to_string()[..8]))
    .execute(pool)
    .await?;

    for (uid, name) in [(user_id, "Alice W5"), (user2_id, "Bob W5")] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(format!("u-{}@example.com", &uid.to_string()[..8]))
        .bind(format!("u-{}", &uid.to_string()[..8]))
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Platform', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("tm-{}", &team_id.to_string()[..8]))
    .execute(pool)
    .await?;
    for uid in [user_id, user2_id] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'prod', $3, '#0000ff')"#,
    )
    .bind(label_id)
    .bind(project_id)
    .bind(format!("lbl-{}", &label_id.to_string()[..8]))
    .execute(pool)
    .await?;

    for (sid, name, ord, is_c, is_a, is_r) in [
        (inc_created, "Investigating", 1, true, false, false),
        (inc_acked, "Acknowledged", 2, false, true, false),
        (inc_resolved, "Resolved", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug",
                 "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, $4, '#ff0000', $5, $6, $7, $8)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("is-{}", &sid.to_string()[..8]))
        .bind(ord)
        .bind(is_c)
        .bind(is_a)
        .bind(is_r)
        .execute(pool)
        .await?;
    }
    for (sid, name, ord) in [(inc_sev1, "SEV1", 1), (inc_sev2, "SEV2", 2)] {
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, $3, $4, '#ff0000', $5)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("sev-{}", &sid.to_string()[..8]))
        .bind(ord)
        .execute(pool)
        .await?;
    }
    for (sid, name, ord, is_c, is_a, is_r) in [
        (alert_created, "Triggered", 1, true, false, false),
        (alert_acked, "Acknowledged", 2, false, true, false),
        (alert_resolved, "Resolved", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color",
                 "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, '#ff0000', $4, $5, $6, $7)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(ord)
        .bind(is_c)
        .bind(is_a)
        .bind(is_r)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("asev-{}", &alert_sev.to_string()[..8]))
    .execute(pool)
    .await?;

    for (msid, name, prio, is_op, is_off) in [
        (mon_op, "Operational", 1, true, false),
        (mon_degraded, "Degraded", 2, false, false),
        (mon_down, "Offline", 3, false, true),
        (mon_maint, "Maintenance", 4, false, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug",
                 "color", "priority", "isOperationalState", "isOfflineState")
               VALUES ($1, 1, $2, $3, $4, '#00ff00', $5, $6, $7)"#,
        )
        .bind(msid)
        .bind(project_id)
        .bind(name)
        .bind(format!("ms-{}", &msid.to_string()[..8]))
        .bind(prio)
        .bind(is_op)
        .bind(is_off)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
             "currentMonitorStatusId", "disableActiveMonitoring",
             "disableActiveMonitoringBecauseOfManualIncident",
             "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
             "keepMonitoringDuringIncidents", "keepResponseContent")
           VALUES ($1, 1, $2, 'Checkout API', $3, 'Website', $4, FALSE, FALSE, FALSE, FALSE, FALSE)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", &monitor_id.to_string()[..8]))
    .bind(mon_op)
    .execute(pool)
    .await?;
    sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
        .bind(monitor_id)
        .bind(label_id)
        .execute(pool)
        .await?;

    Ok(BaseEnv {
        project_id,
        user_id,
        user2_id,
        team_id,
        inc_created,
        inc_acked,
        inc_resolved,
        inc_sev1,
        alert_created,
        alert_resolved,
        alert_sev,
        mon_down,
        mon_degraded,
        mon_maint,
        monitor_id,
        label_id,
    })
}

#[derive(Debug)]
struct MockLlm {
    enabled: AtomicBool,
    calls: AtomicUsize,
}

#[async_trait]
impl ProjectLlm for MockLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        if self.enabled.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(DbError::BadData(
                "AI is disabled for this project.".to_string(),
            ))
        }
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        self.assert_project_ai_enabled(request.project_id).await?;
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        let content = if request.feature == "Incident Call Summary" {
            json!({
                "findings": [{"text": format!("Finding #{n}: DB pool exhausted"), "kind": "Confirmed", "lines": [1]}],
                "stepsTried": [{"text": "Checked pg_stat_activity", "lines": [1]}],
                "decisions": [{"text": "Rolled back deploy v42", "lines": [1]}],
                "actions": [{"text": "Increase max_connections", "owner": "Alice", "lines": [1]}],
                "openQuestions": [{"text": "Why did retries spike?", "lines": [1]}],
                "rootCause": {"outcome": "Suggested", "summary": "Deploy v42 leaked DB connections", "basis": "stated_on_call", "lines": [1]}
            })
            .to_string()
        } else {
            format!(
                "## Generated Draft #{n}\n\nSummary for feature {:?}.",
                request.feature
            )
        };
        Ok(AiLogResponse {
            content,
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: LlmLogRecord::new(request.project_id, LlmLogStatus::Success),
        })
    }
}

#[derive(Debug)]
struct DummyTokens;

#[async_trait]
impl ConnectionTokens for DummyTokens {
    async fn token(&self, _connection_id: Uuid) -> Result<ConnectionToken, TokenError> {
        Err(TokenError::NoAnswer("offline".to_string()))
    }
}

#[tokio::test]
async fn wave5_rules_criteria_alert_incident_and_sla_reminders_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let env = seed_env(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();

    // 1. Pure + PG rules/mod.rs: criteria operators + legacy filters + draft_rule_subject
    let subject = RuleSubject {
        project_id: env.project_id,
        record_id: Uuid::new_v4(),
        title: "Checkout 502 error spike".to_string(),
        description: "Timeout talking to upstream payment gateway".to_string(),
        severity_id: Some(env.inc_sev1),
        created_by_user_id: Some(env.user_id),
        creator_team_ids: HashSet::from([env.team_id]),
        owning_team_ids: HashSet::from([env.team_id]),
        label_ids: HashSet::from([env.label_id]),
        monitors: vec![MonitorRuleInfo {
            id: env.monitor_id,
            name: "Checkout API".to_string(),
            description: "Main checkout endpoint".to_string(),
            monitor_type: "Website".to_string(),
            label_ids: HashSet::from([env.label_id]),
        }],
        host_ids: Vec::new(),
        k8s_cluster_ids: Vec::new(),
        docker_host_ids: Vec::new(),
        podman_host_ids: Vec::new(),
        service_ids: Vec::new(),
    };
    let structured_filter = LegacyRuleFilter {
        criteria: Some(json!({
            "filterCondition": "All",
            "filters": [
                {"field": "title", "operator": "Contains", "value": "502"},
                {"field": "title", "operator": "DoesNotContain", "value": "staging"},
                {"field": "description", "operator": "MatchesPattern", "value": "payment.*gateway"},
                {"field": "description", "operator": "DoesNotMatchPattern", "value": "redis"},
                {"field": "incidentSeverities", "operator": "HasAnyOf", "value": [env.inc_sev1.to_string()]},
                {"field": "labels", "operator": "HasAllOf", "value": [env.label_id.to_string()]},
                {"field": "labels", "operator": "HasNoneOf", "value": [Uuid::new_v4().to_string()]},
                {"field": "monitors", "operator": "HasAnyOf", "value": [env.monitor_id.to_string()]},
                {"field": "monitorLabels", "operator": "HasAnyOf", "value": [env.label_id.to_string()]},
                {"field": "monitorType", "operator": "Equals", "value": "Website"},
                {"field": "creatorTeams", "operator": "HasAnyOf", "value": [env.team_id.to_string()]},
                {"field": "owningTeams", "operator": "HasAnyOf", "value": [env.team_id.to_string()]},
                {"field": "monitorNamePattern", "operator": "Contains", "value": "Checkout"},
                {"field": "monitorDescriptionPattern", "operator": "Contains", "value": "endpoint"}
            ]
        })),
        ..LegacyRuleFilter::default()
    };
    assert!(matches_rule(&structured_filter, &subject));
    let legacy_filter = LegacyRuleFilter {
        severity_ids: HashSet::from([env.inc_sev1]),
        label_ids: HashSet::from([env.label_id]),
        monitor_ids: HashSet::from([env.monitor_id]),
        monitor_label_ids: HashSet::from([env.label_id]),
        monitor_type: Some("Website".to_string()),
        creator_team_ids: HashSet::from([env.team_id]),
        owning_team_ids: HashSet::from([env.team_id]),
        title_pattern: Some("502".to_string()),
        description_pattern: Some("gateway".to_string()),
        monitor_name_pattern: Some("Checkout".to_string()),
        monitor_description_pattern: Some("endpoint".to_string()),
        criteria: None,
    };
    assert!(matches_rule(&legacy_filter, &subject));
    let draft = draft_rule_subject(
        &pool,
        DraftRuleRecord {
            project_id: env.project_id,
            title: "Draft".to_string(),
            description: "Desc".to_string(),
            severity_id: Some(env.inc_sev1),
            created_by_user_id: Some(env.user_id),
            label_ids: vec![env.label_id],
            monitor_ids: vec![env.monitor_id],
            ..DraftRuleRecord::default()
        },
    )
    .await?;
    assert_eq!(draft.monitors.len(), 1);

    // 2. AlertIncidentRule: Waiting -> DeclaredIncident -> LinkedToExistingIncident -> AlreadyLinked -> Resolved
    let air_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertIncidentRule" ("_id", "version", "projectId", "name", "order",
             "isEnabled", "declareAfterInMinutes", "enableGroupingTimeWindow",
             "groupAlertsIntoExistingIncident", "groupByAffectedResource", "groupByAlertLabels",
             "groupByAlertTitle", "groupByMonitor", "groupByMonitorLabels", "groupBySeverity",
             "showIncidentOnStatusPage", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Promote Critical', 1, TRUE, 5, TRUE, TRUE, TRUE, TRUE, TRUE,
                   TRUE, TRUE, TRUE, TRUE, $3)"#,
    )
    .bind(air_rule_id)
    .bind(env.project_id)
    .bind(env.inc_sev1)
    .execute(&pool)
    .await?;

    let alert1 = Uuid::new_v4();
    let alert2 = Uuid::new_v4();
    let alert_res = Uuid::new_v4();
    for (num, (aid, st, created)) in [
        (alert1, env.alert_created, now),
        (alert2, env.alert_created, now - ChronoDuration::minutes(10)),
        (
            alert_res,
            env.alert_resolved,
            now - ChronoDuration::minutes(10),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
                 "alertSeverityId", "monitorId", "alertNumber", "alertNumberWithPrefix", "createdAt")
               VALUES ($1, 1, $2, 'Checkout 502', $3, $4, $5, $6, $7, $8)"#,
        )
        .bind(aid)
        .bind(env.project_id)
        .bind(st)
        .bind(env.alert_sev)
        .bind(env.monitor_id)
        .bind((num + 1) as i32)
        .bind(format!("ALT-{}", num + 1))
        .bind(created)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "AlertLabel" ("alertId", "labelId") VALUES ($1, $2)"#)
            .bind(aid)
            .bind(env.label_id)
            .execute(&pool)
            .await?;
    }

    let dashboard_url = DashboardUrl::default();
    assert_eq!(
        evaluate_alert_incident_rules(
            &pool,
            &service,
            SECRET,
            &dashboard_url,
            env.project_id,
            alert_res,
            now
        )
        .await?,
        AlertIncidentRuleResult::Resolved
    );
    assert!(matches!(
        evaluate_alert_incident_rules(
            &pool,
            &service,
            SECRET,
            &dashboard_url,
            env.project_id,
            alert1,
            now
        )
        .await?,
        AlertIncidentRuleResult::Waiting(_)
    ));
    let declared = evaluate_alert_incident_rules(
        &pool,
        &service,
        SECRET,
        &dashboard_url,
        env.project_id,
        alert1,
        now + ChronoDuration::minutes(6),
    )
    .await?;
    let inc_id = match declared {
        AlertIncidentRuleResult::DeclaredIncident(id) => id,
        other => return Err(format!("expected DeclaredIncident, got {other:?}").into()),
    };
    assert_eq!(
        evaluate_alert_incident_rules(
            &pool,
            &service,
            SECRET,
            &dashboard_url,
            env.project_id,
            alert1,
            now
        )
        .await?,
        AlertIncidentRuleResult::AlreadyLinked
    );
    let linked = evaluate_alert_incident_rules(
        &pool,
        &service,
        SECRET,
        &dashboard_url,
        env.project_id,
        alert2,
        now + ChronoDuration::minutes(6),
    )
    .await?;
    assert_eq!(
        linked,
        AlertIncidentRuleResult::LinkedToExistingIncident(inc_id)
    );

    // 3. IncidentSlaRule + SLA start / state change / recalculate + ReminderRule match & refresh
    let sla_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSlaRule" ("_id", "version", "projectId", "name", "order",
             "isEnabled", "responseTimeInMinutes", "resolutionTimeInMinutes",
             "atRiskThresholdInPercentage")
           VALUES ($1, 1, $2, 'SEV1 SLA', 1, TRUE, 15, 60, 80)"#,
    )
    .bind(sla_rule_id)
    .bind(env.project_id)
    .execute(&pool)
    .await?;
    let sla_id = start_sla_for_incident(&pool, &service, env.project_id, inc_id).await?;
    assert!(sla_id.is_some());
    on_incident_state_changed_sla(&pool, env.project_id, inc_id, env.inc_acked, now).await?;
    recalculate_sla_for_incident(&pool, &service, env.project_id, inc_id).await?;
    on_incident_state_changed_sla(
        &pool,
        env.project_id,
        inc_id,
        env.inc_resolved,
        now + ChronoDuration::minutes(10),
    )
    .await?;

    let rem_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentReminderRule" ("_id", "version", "projectId", "name", "order",
             "isEnabled", "reminderIntervalInMinutes", "reminderTarget", "stopRemindersOnState")
           VALUES ($1, 1, $2, 'Open Incident Reminder', 1, TRUE, 30, 'Owners', 'Resolved')"#,
    )
    .bind(rem_rule_id)
    .bind(env.project_id)
    .execute(&pool)
    .await?;
    assert!(find_matching_reminder_rule(
        &pool,
        ReminderRecordKind::Incident,
        env.project_id,
        inc_id
    )
    .await?
    .is_some());
    refresh_reminder_schedule(
        &pool,
        ReminderRecordKind::Incident,
        env.project_id,
        inc_id,
        now,
    )
    .await?;
    refresh_open_records_for_reminder_rule(
        &pool,
        ReminderRecordKind::Incident,
        env.project_id,
        now,
    )
    .await?;
    assert!(
        load_rule_subject(&pool, RuleRecordKind::Incident, env.project_id, inc_id)
            .await?
            .is_some()
    );
    Ok(())
}

#[tokio::test]
async fn wave5_lifecycle_postmortem_episode_roles_and_maintenance_hooks_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let env = seed_env(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();
    let root = InteractionProps::root();
    let mut user_props = InteractionProps::root();
    user_props.is_root = false;
    user_props.user_id = Some(env.user_id.to_string());
    user_props.tenant_id = Some(env.project_id.to_string());

    // 1. Seed primary IncidentRole + create IncidentEpisode with miscDataProps.episodeRoles!
    let primary_role_id = Uuid::new_v4();
    let second_role_id = Uuid::new_v4();
    for (rid, name, primary) in [
        (primary_role_id, "Incident Commander", true),
        (second_role_id, "Comms Lead", false),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentRole" ("_id", "version", "projectId", "name", "slug",
                 "color", "isPrimaryRole", "canAssignMultipleUsers")
               VALUES ($1, 1, $2, $3, $4, '#ff0000', $5, TRUE)"#,
        )
        .bind(rid)
        .bind(env.project_id)
        .bind(name)
        .bind(format!("role-{}", &rid.to_string()[..8]))
        .bind(primary)
        .execute(&pool)
        .await?;
    }

    let Some(ep_table) = find_table("IncidentEpisode") else {
        return Err("missing IncidentEpisode".into());
    };
    let mut ep_props = root.clone();
    ep_props.user_id = Some(env.user_id.to_string());
    let mut ep_data = Map::new();
    ep_data.insert("projectId".into(), json!(env.project_id.to_string()));
    ep_data.insert("title".into(), json!("Episode With Roles"));
    ep_data.insert(
        "currentIncidentStateId".into(),
        json!(env.inc_created.to_string()),
    );
    ep_data.insert("incidentSeverityId".into(), json!(env.inc_sev1.to_string()));
    let mut ep_cb = CreateBy::new(ep_data, ep_props);
    ep_cb.misc_data_props.insert(
        "episodeRoles".to_string(),
        json!([{"roleId": second_role_id.to_string(), "userIds": [env.user2_id.to_string()]}]),
    );
    let ep_row = service.create_with(ep_table, ep_cb).await?;
    let ep_id = Uuid::parse_str(
        ep_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;
    let role_members: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentEpisodeRoleMember" WHERE "incidentEpisodeId" = $1"#,
    )
    .bind(ep_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        role_members >= 2,
        "expected explicit + defaulted primary role, got {role_members}"
    );

    // 2. Create Incident + linked Alert + IncidentStateTimeline with miscDataProps notes & rootCause -> cascade ack & resolve!
    let Some(inc_table) = find_table("Incident") else {
        return Err("missing Incident".into());
    };
    let mut inc_data = Map::new();
    inc_data.insert("projectId".into(), json!(env.project_id.to_string()));
    inc_data.insert("title".into(), json!("Lifecycle Cascade Inc"));
    inc_data.insert("incidentSeverityId".into(), json!(env.inc_sev1.to_string()));
    let inc_row = service
        .create(inc_table, inc_data, &root, Vec::new())
        .await?;
    let inc_id = Uuid::parse_str(
        inc_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;

    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
             "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, 'Linked Alert', $3, $4, 1, 'ALT-1')"#,
    )
    .bind(alert_id)
    .bind(env.project_id)
    .bind(env.alert_created)
    .bind(env.alert_sev)
    .execute(&pool)
    .await?;
    let Some(ia_table) = find_table("IncidentAlert") else {
        return Err("missing IncidentAlert".into());
    };
    let mut ia_data = Map::new();
    ia_data.insert("projectId".into(), json!(env.project_id.to_string()));
    ia_data.insert("incidentId".into(), json!(inc_id.to_string()));
    ia_data.insert("alertId".into(), json!(alert_id.to_string()));
    service.create(ia_table, ia_data, &root, Vec::new()).await?;

    let Some(ist_table) = find_table("IncidentStateTimeline") else {
        return Err("missing IncidentStateTimeline".into());
    };
    let mut ack_props = root.clone();
    ack_props.user_id = Some(env.user_id.to_string());
    let mut ack_data = Map::new();
    ack_data.insert("projectId".into(), json!(env.project_id.to_string()));
    ack_data.insert("incidentId".into(), json!(inc_id.to_string()));
    ack_data.insert("incidentStateId".into(), json!(env.inc_acked.to_string()));
    ack_data.insert(
        "startsAt".into(),
        json!((now + ChronoDuration::seconds(5)).to_rfc3339()),
    );
    let mut ack_cb = CreateBy::new(ack_data, ack_props);
    ack_cb
        .misc_data_props
        .insert("privateNote".into(), json!("Investigating DB locks"));
    ack_cb
        .misc_data_props
        .insert("publicNote".into(), json!("We identified the issue"));
    ack_cb.misc_data_props.insert(
        "writtenRootCause".into(),
        json!("Lock contention on orders table"),
    );
    service.create_with(ist_table, ack_cb).await?;

    let mut res_data = Map::new();
    res_data.insert("projectId".into(), json!(env.project_id.to_string()));
    res_data.insert("incidentId".into(), json!(inc_id.to_string()));
    res_data.insert(
        "incidentStateId".into(),
        json!(env.inc_resolved.to_string()),
    );
    res_data.insert(
        "startsAt".into(),
        json!((now + ChronoDuration::seconds(10)).to_rfc3339()),
    );
    service
        .create(ist_table, res_data, &root, Vec::new())
        .await?;

    // 3. Postmortem Version, Comment, ActionItem hooks!
    sqlx::query(
        r#"INSERT INTO "IncidentPostmortemDocument" ("_id", "version", "projectId", "incidentId",
             "state", "writtenMarkdown", "isWriteBackPending", "pendingEditBytes", "pendingEditCount")
           VALUES ($1, 1, $2, $3, $4, '# Live Draft', TRUE, 12, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(env.project_id)
    .bind(inc_id)
    .bind(vec![0u8, 1u8])
    .execute(&pool)
    .await?;

    let Some(pmv_table) = find_table("IncidentPostmortemVersion") else {
        return Err("missing IncidentPostmortemVersion".into());
    };
    let mut pmv_ok = Map::new();
    pmv_ok.insert("projectId".into(), json!(env.project_id.to_string()));
    pmv_ok.insert("incidentId".into(), json!(inc_id.to_string()));
    pmv_ok.insert("kind".into(), json!("Saved"));
    pmv_ok.insert("name".into(), json!("Initial review"));
    let pmv_created = service.create(pmv_table, pmv_ok, &root, Vec::new()).await?;
    assert_eq!(
        pmv_created.record.get("markdown").and_then(Value::as_str),
        Some("# Live Draft")
    );

    // Non-root EditingSession refused, and >100 char name refused!
    let mut pmv_bad_kind = Map::new();
    pmv_bad_kind.insert("projectId".into(), json!(env.project_id.to_string()));
    pmv_bad_kind.insert("incidentId".into(), json!(inc_id.to_string()));
    pmv_bad_kind.insert("kind".into(), json!("EditingSession"));
    assert!(service
        .create(pmv_table, pmv_bad_kind, &user_props, Vec::new())
        .await
        .is_err());
    let mut pmv_long = Map::new();
    pmv_long.insert("projectId".into(), json!(env.project_id.to_string()));
    pmv_long.insert("incidentId".into(), json!(inc_id.to_string()));
    pmv_long.insert("kind".into(), json!("BeforeReplace"));
    pmv_long.insert("name".into(), json!("x".repeat(120)));
    assert!(service
        .create(pmv_table, pmv_long, &root, Vec::new())
        .await
        .is_err());

    let Some(pmc_table) = find_table("IncidentPostmortemComment") else {
        return Err("missing IncidentPostmortemComment".into());
    };
    let mut c_root = Map::new();
    c_root.insert("projectId".into(), json!(env.project_id.to_string()));
    c_root.insert("incidentId".into(), json!(inc_id.to_string()));
    c_root.insert("note".into(), json!("Please add timeline timestamps"));
    c_root.insert("quotedText".into(), json!("Live Draft"));
    c_root.insert(
        "mentionedUserIds".into(),
        json!([env.user2_id.to_string(), Uuid::new_v4().to_string()]),
    );
    let c_root_row = service.create(pmc_table, c_root, &root, Vec::new()).await?;
    let c_root_id = Uuid::parse_str(
        c_root_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;

    let mut c_reply = Map::new();
    c_reply.insert("projectId".into(), json!(env.project_id.to_string()));
    c_reply.insert("incidentId".into(), json!(inc_id.to_string()));
    c_reply.insert("threadId".into(), json!(c_root_id.to_string()));
    c_reply.insert("note".into(), json!("Added timestamps!"));
    let c_reply_row = service
        .create(pmc_table, c_reply, &root, Vec::new())
        .await?;
    let c_reply_id = Uuid::parse_str(
        c_reply_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;

    // Reply-to-reply refused, resolve reply refused, resolve root succeeds!
    let mut c_nested = Map::new();
    c_nested.insert("projectId".into(), json!(env.project_id.to_string()));
    c_nested.insert("incidentId".into(), json!(inc_id.to_string()));
    c_nested.insert("threadId".into(), json!(c_reply_id.to_string()));
    c_nested.insert("note".into(), json!("Nested"));
    assert!(service
        .create(pmc_table, c_nested, &root, Vec::new())
        .await
        .is_err());

    let mut resolve_q = Map::new();
    resolve_q.insert("_id".into(), json!(c_reply_id.to_string()));
    let mut resolve_d = Map::new();
    resolve_d.insert("isResolved".into(), json!(true));
    assert!(service
        .update_one_by(pmc_table, resolve_q, resolve_d.clone(), &root)
        .await
        .is_err());

    let mut root_q = Map::new();
    root_q.insert("_id".into(), json!(c_root_id.to_string()));
    service
        .update_one_by(pmc_table, root_q, resolve_d, &root)
        .await?;

    let Some(pma_table) = find_table("IncidentPostmortemActionItem") else {
        return Err("missing IncidentPostmortemActionItem".into());
    };
    let mut act = Map::new();
    act.insert("projectId".into(), json!(env.project_id.to_string()));
    act.insert("incidentId".into(), json!(inc_id.to_string()));
    act.insert("title".into(), json!("Add circuit breaker"));
    act.insert("status".into(), json!("Open"));
    let act_row = service.create(pma_table, act, &root, Vec::new()).await?;
    let act_id = Uuid::parse_str(
        act_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;
    for next_status in ["Done", "Open", "WontDo"] {
        let mut q = Map::new();
        q.insert("_id".into(), json!(act_id.to_string()));
        let mut d = Map::new();
        d.insert("status".into(), json!(next_status));
        service.update_one_by(pma_table, q, d, &root).await?;
    }

    // 4. ScheduledMaintenance update hook recalculating nextSubscriberNotificationBeforeTheEventAt
    let sm_sched = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name",
             "slug", "color", "order", "isScheduledState")
           VALUES ($1, 1, $2, 'Scheduled', $3, '#0000ff', 1, TRUE)"#,
    )
    .bind(sm_sched)
    .bind(env.project_id)
    .bind(format!("sms-{}", &sm_sched.to_string()[..8]))
    .execute(&pool)
    .await?;
    let Some(sm_table) = find_table("ScheduledMaintenance") else {
        return Err("missing ScheduledMaintenance".into());
    };
    let mut sm_data = Map::new();
    sm_data.insert("projectId".into(), json!(env.project_id.to_string()));
    sm_data.insert("title".into(), json!("DB Upgrade"));
    sm_data.insert(
        "startsAt".into(),
        json!((now + ChronoDuration::hours(3)).to_rfc3339()),
    );
    sm_data.insert(
        "endsAt".into(),
        json!((now + ChronoDuration::hours(4)).to_rfc3339()),
    );
    sm_data.insert(
        "sendSubscriberNotificationsOnBeforeTheEvent".into(),
        json!([{"intervalType": "Hour", "intervalCount": 1}]),
    );
    let sm_row = service.create(sm_table, sm_data, &root, Vec::new()).await?;
    let sm_id = sm_row
        .record
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut sm_q = Map::new();
    sm_q.insert("_id".into(), json!(sm_id));
    let mut sm_upd = Map::new();
    sm_upd.insert(
        "startsAt".into(),
        json!((now + ChronoDuration::hours(5)).to_rfc3339()),
    );
    service.update_one_by(sm_table, sm_q, sm_upd, &root).await?;
    Ok(())
}

#[tokio::test]
async fn wave5_oncall_schedule_holiday_and_escalation_rule_hooks_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let env = seed_env(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let root = InteractionProps::root();

    // 1. ScheduleHooks: create with firstLayerUsers + firstLayerRotation, update timezone, delete cascade!
    let Some(sched_table) = find_table("OnCallDutyPolicySchedule") else {
        return Err("missing OnCallDutyPolicySchedule".into());
    };
    let mut sc_bad_cb = CreateBy::new(
        Map::from_iter([
            ("projectId".to_string(), json!(env.project_id.to_string())),
            ("name".to_string(), json!("Bad Rot")),
        ]),
        root.clone(),
    );
    sc_bad_cb
        .misc_data_props
        .insert("firstLayerRotation".into(), json!("Daily"));
    assert!(service.create_with(sched_table, sc_bad_cb).await.is_err());

    let mut sc_data = Map::new();
    sc_data.insert("projectId".into(), json!(env.project_id.to_string()));
    sc_data.insert("name".into(), json!("Follow the Sun"));
    sc_data.insert("timezone".into(), json!("America/New_York"));
    let mut sc_cb = CreateBy::new(sc_data, root.clone());
    sc_cb.misc_data_props.insert(
        "firstLayerUsers".into(),
        json!([env.user_id.to_string(), env.user2_id.to_string()]),
    );
    sc_cb.misc_data_props.insert(
        "firstLayerRotation".into(),
        json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}}),
    );
    let sc_row = service.create_with(sched_table, sc_cb).await?;
    let sched_id = Uuid::parse_str(
        sc_row
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;

    let layer_cnt: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyScheduleLayer" WHERE "onCallDutyPolicyScheduleId" = $1"#,
    )
    .bind(sched_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(layer_cnt, 1);

    // Update timezone -> shifts layer startsAt/handOffTime!
    let mut sc_q = Map::new();
    sc_q.insert("_id".into(), json!(sched_id.to_string()));
    let mut sc_upd = Map::new();
    sc_upd.insert("timezone".into(), json!("Europe/London"));
    service
        .update_one_by(sched_table, sc_q.clone(), sc_upd, &root)
        .await?;

    // Set roster user on schedule so EscalationRuleSchedule opens time log!
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule" SET "currentUserIdOnRoster" = $2 WHERE "_id" = $1"#,
    )
    .bind(sched_id)
    .bind(env.user_id)
    .execute(&pool)
    .await?;

    // 2. Policy + EscalationRule + RuleUser/RuleTeam/RuleSchedule create & delete (opens & closes TimeLogs!)
    let Some(pol_table) = find_table("OnCallDutyPolicy") else {
        return Err("missing OnCallDutyPolicy".into());
    };
    let mut pol_data = Map::new();
    pol_data.insert("projectId".into(), json!(env.project_id.to_string()));
    pol_data.insert("name".into(), json!("Hooks Policy"));
    let pol_row = service
        .create(pol_table, pol_data, &root, Vec::new())
        .await?;
    let pol_id = pol_row
        .record
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    let Some(rule_table) = find_table("OnCallDutyPolicyEscalationRule") else {
        return Err("missing OnCallDutyPolicyEscalationRule".into());
    };
    let mut r_data = Map::new();
    r_data.insert("projectId".into(), json!(env.project_id.to_string()));
    r_data.insert("onCallDutyPolicyId".into(), json!(&pol_id));
    r_data.insert("name".into(), json!("L1"));
    r_data.insert("order".into(), json!(1));
    r_data.insert("escalateAfterInMinutes".into(), json!(10));
    let r_row = service
        .create(rule_table, r_data, &root, Vec::new())
        .await?;
    let rule_id = r_row
        .record
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    for (tbl_name, col, target_id) in [
        (
            "OnCallDutyPolicyEscalationRuleUser",
            "userId",
            env.user_id.to_string(),
        ),
        (
            "OnCallDutyPolicyEscalationRuleTeam",
            "teamId",
            env.team_id.to_string(),
        ),
        (
            "OnCallDutyPolicyEscalationRuleSchedule",
            "onCallDutyPolicyScheduleId",
            sched_id.to_string(),
        ),
    ] {
        let Some(tbl) = find_table(tbl_name) else {
            return Err(format!("missing {tbl_name}").into());
        };
        let mut d = Map::new();
        d.insert("projectId".into(), json!(env.project_id.to_string()));
        d.insert("onCallDutyPolicyId".into(), json!(&pol_id));
        d.insert("onCallDutyPolicyEscalationRuleId".into(), json!(&rule_id));
        d.insert(col.into(), json!(&target_id));
        let created = service.create(tbl, d, &root, Vec::new()).await?;
        let cid = Uuid::parse_str(
            created
                .record
                .get("_id")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        )?;
        service.delete_one_by_id(tbl, cid, false, &root).await?;
    }

    // Delete schedule -> cascades layers/layer-users/time logs!
    service
        .delete_one_by_id(sched_table, sched_id, false, &root)
        .await?;

    // 3. HolidayCalendarHooks: normalize HTTPS URL, reject invalid URL, clear URL on update
    let Some(hc_table) = find_table("HolidayCalendar") else {
        return Err("missing HolidayCalendar".into());
    };
    let mut hc_bad = Map::new();
    hc_bad.insert("projectId".into(), json!(env.project_id.to_string()));
    hc_bad.insert("name".into(), json!("Bad Cal"));
    hc_bad.insert("calendarUrl".into(), json!("ftp://bad.invalid/cal.ics"));
    assert!(service
        .create(hc_table, hc_bad, &root, Vec::new())
        .await
        .is_err());

    let mut hc_ok = Map::new();
    hc_ok.insert("projectId".into(), json!(env.project_id.to_string()));
    hc_ok.insert("name".into(), json!("US Holidays"));
    hc_ok.insert(
        "calendarUrl".into(),
        json!("https://calendar.example.com/us.ics"),
    );
    let hc_row = service.create(hc_table, hc_ok, &root, Vec::new()).await?;
    assert_eq!(
        hc_row.record.get("calendarHost").and_then(Value::as_str),
        Some("calendar.example.com")
    );
    let hc_id = hc_row
        .record
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut hc_q = Map::new();
    hc_q.insert("_id".into(), json!(hc_id));
    let mut hc_clear = Map::new();
    hc_clear.insert("calendarUrl".into(), Value::Null);
    service
        .update_one_by(hc_table, hc_q, hc_clear, &root)
        .await?;
    Ok(())
}

#[tokio::test]
async fn wave5_pg_store_who_told_affected_resources_and_subscriber_audience_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let env = seed_env(&pool).await?;
    let now = Utc::now();

    let inc_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "declaredAt", "isVisibleOnStatusPage",
             "isScopedToStatusPages")
           VALUES ($1, 1, $2, 'Audience Inc', $3, $4, $5, 1, 'INC-1', $6, TRUE, TRUE)"#,
    )
    .bind(inc_id)
    .bind(env.project_id)
    .bind(format!("ai-{}", &inc_id.to_string()[..8]))
    .bind(env.inc_created)
    .bind(env.inc_sev1)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(env.monitor_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
             "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, 'Audience Alert', $3, $4, 1, 'ALT-1')"#,
    )
    .bind(alert_id)
    .bind(env.project_id)
    .bind(env.alert_created)
    .bind(env.alert_sev)
    .execute(&pool)
    .await?;

    // 1. PgIncidentsStore: add_who_was_told & list_who_was_told across ALL 8 channels + error arm
    let pg_store = PgIncidentsStore::new(pool.clone());
    for (ch, label) in [
        ("Email", "alice@example.com"),
        ("SMS", "+15551234567"),
        ("Call", "+15551234567"),
        ("Push", "iPhone 16"),
        ("WhatsApp", "+15551234567"),
        ("Telegram", "99887766"),
        ("Webhook", "https://hooks.example.com/inc"),
        ("Slack", "#incidents"),
    ] {
        pg_store
            .add_who_was_told(WhoWasToldEntry {
                id: Uuid::new_v4().to_string(),
                project_id: env.project_id.to_string(),
                record_kind: "incident".to_string(),
                record_id: inc_id.to_string(),
                channel: ch.to_string(),
                recipient_label: label.to_string(),
                status: "Sent".to_string(),
                sent_at: now,
                restricted: false,
                ..WhoWasToldEntry::default()
            })
            .await?;
    }
    let told = pg_store
        .list_who_was_told(&env.project_id.to_string(), "incident", &inc_id.to_string())
        .await?;
    assert_eq!(told.len(), 8);
    assert!(pg_store
        .add_who_was_told(WhoWasToldEntry {
            id: Uuid::new_v4().to_string(),
            project_id: env.project_id.to_string(),
            record_kind: "episode".to_string(),
            record_id: inc_id.to_string(),
            channel: "Email".to_string(),
            recipient_label: "a@b.c".to_string(),
            status: "Sent".to_string(),
            sent_at: now,
            ..WhoWasToldEntry::default()
        })
        .await
        .is_err());

    // Affected resources + monitor/status-page upserts
    pg_store
        .upsert_affected_resource(AffectedResourceEntry {
            id: Uuid::new_v4().to_string(),
            project_id: env.project_id.to_string(),
            kind: "Service".to_string(),
            name: "Checkout Service".to_string(),
            subtitle: Some("Core payments".to_string()),
            detail: None,
            search_text: None,
            label_ids: Vec::new(),
            owner_user_ids: Vec::new(),
            owner_team_ids: Vec::new(),
        })
        .await?;
    let resources = pg_store
        .list_affected_resources(&env.project_id.to_string())
        .await?;
    assert!(resources.len() >= 2);
    pg_store
        .upsert_monitor(MonitorSummary {
            id: Uuid::new_v4().to_string(),
            project_id: env.project_id.to_string(),
            name: "Extra Mon".to_string(),
            monitor_type: "API".to_string(),
            status_page_ids: Vec::new(),
            on_call_policy_ids: Vec::new(),
            default_severity_id: None,
            monitor_group_ids: Vec::new(),
            monitor_steps: None,
        })
        .await?;
    pg_store
        .upsert_status_page(StatusPageSummary {
            id: Uuid::new_v4().to_string(),
            project_id: env.project_id.to_string(),
            name: "Extra Page".to_string(),
            email_subscriber_count: 0,
            sms_subscriber_count: 0,
            webhook_subscriber_count: 0,
            enable_notifications: true,
        })
        .await?;

    // 2. Subscriber audience validation + PG query covering ALL exclusion reasons + counts!
    assert!(parse_subscriber_audience_request(&Map::new()).is_err());
    let mut both = Map::new();
    both.insert("incidentId".into(), json!(inc_id.to_string()));
    both.insert("monitorIds".into(), json!([env.monitor_id.to_string()]));
    assert!(parse_subscriber_audience_request(&both).is_err());

    let sp_notified = Uuid::new_v4();
    let sp_outside = Uuid::new_v4();
    let sp_hides = Uuid::new_v4();
    let sp_noff = Uuid::new_v4();
    let sp_no_mon = Uuid::new_v4();
    for (spid, name, send_n, show_inc, only_scoped, link_mon) in [
        (sp_notified, "Public Status", true, true, false, true),
        (sp_outside, "Outside Scope", true, true, false, true),
        (sp_hides, "Hides Incidents", true, false, false, true),
        (sp_noff, "Notifications Off", false, true, false, true),
        (sp_no_mon, "No Monitor Listed", true, true, false, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug",
                 "sendSubscriberNotifications", "showIncidentsOnStatusPage",
                 "onlyShowScopedIncidents")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
        )
        .bind(spid)
        .bind(env.project_id)
        .bind(name)
        .bind(format!("sp-{}", &spid.to_string()[..8]))
        .bind(send_n)
        .bind(show_inc)
        .bind(only_scoped)
        .execute(&pool)
        .await?;
        if link_mon {
            sqlx::query(
                r#"INSERT INTO "StatusPageResource" ("_id", "version", "projectId",
                     "statusPageId", "monitorId", "displayName", "order")
                   VALUES ($1, 1, $2, $3, $4, 'Checkout API', 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(env.project_id)
            .bind(spid)
            .bind(env.monitor_id)
            .execute(&pool)
            .await?;
        }
    }
    // Scope incident to sp_notified, sp_hides, sp_noff, sp_no_mon (leaving sp_outside out!)
    for spid in [sp_notified, sp_hides, sp_noff, sp_no_mon] {
        sqlx::query(
            r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId") VALUES ($1, $2)"#,
        )
        .bind(inc_id)
        .bind(spid)
        .execute(&pool)
        .await?;
    }
    // Active subscribers on sp_notified (email + sms + webhook)
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber" ("_id", "version", "projectId", "statusPageId",
             "subscriberEmail", "isUnsubscribed", "isSubscriptionConfirmed", "isAddedByTeam")
           VALUES ($1, 1, $2, $3, 'sub@example.com', FALSE, TRUE, FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(env.project_id)
    .bind(sp_notified)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber" ("_id", "version", "projectId", "statusPageId",
             "subscriberPhone", "isUnsubscribed", "isSubscriptionConfirmed", "isAddedByTeam")
           VALUES ($1, 1, $2, $3, '+15550001111', FALSE, TRUE, FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(env.project_id)
    .bind(sp_notified)
    .execute(&pool)
    .await?;

    let state = IncidentsDomainState::new(
        Arc::new(InMemoryAuthResolver::new(SECRET)),
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        SECRET,
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    let audience = build_subscriber_audience(
        &state,
        &env.project_id.to_string(),
        &InteractionProps::root(),
        SubscriberAudienceRequest::Incident {
            incident_id: inc_id.to_string(),
            exclude_status_pages_notified_on_creation: false,
        },
    )
    .await?;
    assert!(audience.has_monitors);
    assert!(audience.is_scoped);
    assert_eq!(audience.status_pages.len(), 1);
    assert_eq!(audience.status_pages[0].subscriber_counts.email, 1);
    assert_eq!(audience.status_pages[0].subscriber_counts.sms, 1);
    let reasons: Vec<SubscriberAudienceExclusionReason> = audience
        .excluded_status_pages
        .iter()
        .map(|e| e.reason)
        .collect();
    assert!(reasons.contains(&SubscriberAudienceExclusionReason::OutsideIncidentScope));
    assert!(reasons.contains(&SubscriberAudienceExclusionReason::HidesIncidents));
    assert!(reasons.contains(&SubscriberAudienceExclusionReason::NotificationsOff));
    assert_eq!(audience.selected_status_pages_not_listing_monitors.len(), 1);

    // Draft request mode too
    let draft_aud = build_subscriber_audience(
        &state,
        &env.project_id.to_string(),
        &InteractionProps::root(),
        SubscriberAudienceRequest::Draft {
            monitor_ids: vec![env.monitor_id.to_string()],
            status_page_ids: Vec::new(),
        },
    )
    .await?;
    assert_eq!(draft_aud.status_pages.len(), 2); // sp_notified + sp_outside
    Ok(())
}

#[tokio::test]
async fn wave5_live_ai_draft_provider_and_call_transcript_removal_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let env = seed_env(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();

    let inc_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let ep_id = Uuid::new_v4();
    let sm_state_id = Uuid::new_v4();
    let sm_id = Uuid::new_v4();
    let call_id = Uuid::new_v4();
    let call_del_id = Uuid::new_v4();
    let call_rm_signin = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'AI Draft Inc', $3, $4, $5, 1, 'INC-1', $6)"#,
    )
    .bind(inc_id)
    .bind(env.project_id)
    .bind(format!("adi-{}", &inc_id.to_string()[..8]))
    .bind(env.inc_created)
    .bind(env.inc_sev1)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
             "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, 'AI Draft Alert', $3, $4, 1, 'ALT-1')"#,
    )
    .bind(alert_id)
    .bind(env.project_id)
    .bind(env.alert_created)
    .bind(env.alert_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title",
             "currentIncidentStateId", "incidentCount", "isManuallyCreated",
             "isOnCallPolicyExecuted", "isOwnerNotifiedOfEpisodeCreation", "isVisibleOnStatusPage")
           VALUES ($1, 1, $2, 'AI Draft Episode', $3, 1, TRUE, FALSE, FALSE, TRUE)"#,
    )
    .bind(ep_id)
    .bind(env.project_id)
    .bind(env.inc_created)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name",
             "slug", "color", "order", "isScheduledState")
           VALUES ($1, 1, $2, 'Scheduled', $3, '#0000ff', 1, TRUE)"#,
    )
    .bind(sm_state_id)
    .bind(env.project_id)
    .bind(format!("sms2-{}", &sm_state_id.to_string()[..8]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug",
             "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
           VALUES ($1, 1, $2, 'AI Draft Maint', $3, $4, $5, $6)"#,
    )
    .bind(sm_id)
    .bind(env.project_id)
    .bind(format!("sm2-{}", &sm_id.to_string()[..8]))
    .bind(sm_state_id)
    .bind(now + ChronoDuration::hours(1))
    .bind(now + ChronoDuration::hours(2))
    .execute(&pool)
    .await?;

    // 1. LiveAiDraftProvider across all 5 DraftKinds + summarize_call_transcript (empty + single + multi-part) + start_code_task!
    let mock_llm = Arc::new(MockLlm {
        enabled: AtomicBool::new(true),
        calls: AtomicUsize::new(0),
    });
    let provider =
        LiveAiDraftProvider::new(Arc::clone(&mock_llm) as Arc<dyn ProjectLlm>, pool.clone())
            .with_encryption_secret(SECRET);

    for (kind, rec_id, title) in [
        (DraftKind::IncidentPostmortem, inc_id, "AI Draft Inc"),
        (
            DraftKind::IncidentNote(NoteAudience::Public),
            inc_id,
            "AI Draft Inc",
        ),
        (DraftKind::EpisodePostmortem, ep_id, "AI Draft Episode"),
        (DraftKind::AlertNote, alert_id, "AI Draft Alert"),
        (
            DraftKind::ScheduledMaintenanceNote(NoteAudience::Internal),
            sm_id,
            "AI Draft Maint",
        ),
    ] {
        let draft = provider
            .generate_draft(&DraftRequest {
                project_id: env.project_id.to_string(),
                kind,
                record_id: rec_id.to_string(),
                record_title: title.to_string(),
                template: Some("## Overview\n".to_string()),
                reader: InteractionProps::root(),
                llm_provider_id: None,
            })
            .await?;
        assert!(draft.contains("Generated Draft"));
    }

    // Call transcript summary: empty, single-part, multi-part combine!
    let empty_sum = provider
        .summarize_call_transcript(
            &env.project_id.to_string(),
            &call_id.to_string(),
            "   ",
            None,
        )
        .await?;
    assert!(empty_sum.summary["findings"]
        .as_array()
        .is_some_and(Vec::is_empty));

    sqlx::query(
        r#"INSERT INTO "IncidentVideoCall" ("_id", "version", "projectId", "incidentId",
             "provider", "joinUrl", "title", "transcript", "transcriptSource",
             "transcriptAddedAt", "callSummaryStatus", "callSummaryPosts")
           VALUES ($1, 1, $2, $3, 'Zoom', 'https://zoom.us/j/1', 'War Room',
                   '00:01 Alice: DB pool maxed out', $4, $5, 'Ready', $6)"#,
    )
    .bind(call_id)
    .bind(env.project_id)
    .bind(inc_id)
    .bind(PROVIDER_SOURCE)
    .bind(now)
    .bind(json!({"version": 1, "posts": []}))
    .execute(&pool)
    .await?;

    let single = provider
        .summarize_call_transcript(
            &env.project_id.to_string(),
            &call_id.to_string(),
            "00:01\tAlice\tDB pool maxed out\n00:02\tBob\tRolling back v42",
            Some(&env.user_id.to_string()),
        )
        .await?;
    assert!(single.suggested_root_cause.is_some());

    // Multi-part transcript (>45k chars) exercises combine step!
    let long_transcript = (0..900)
        .map(|i| format!("00:{:02}\tAlice\tInvestigating DB pool leak and connection timeout line #{i} with stack trace context", i % 60))
        .collect::<Vec<_>>()
        .join("\n");
    let multi = provider
        .summarize_call_transcript(
            &env.project_id.to_string(),
            &call_id.to_string(),
            &long_transcript,
            None,
        )
        .await?;
    assert!(multi.summary["findings"]
        .as_array()
        .is_some_and(|a| !a.is_empty()));

    // start_code_task validation + happy path + duplicate active run conflict
    let act_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentPostmortemActionItem" ("_id", "version", "projectId",
             "incidentId", "title", "status")
           VALUES ($1, 1, $2, $3, 'Fix connection leak', 'Open')"#,
    )
    .bind(act_id)
    .bind(env.project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
             "repositoryHostedAt", "organizationName", "repositoryName")
           VALUES ($1, 1, $2, 'api-repo', $3, 'GitHub', 'acme', 'api')"#,
    )
    .bind(repo_id)
    .bind(env.project_id)
    .bind(format!("repo-{}", &repo_id.to_string()[..8]))
    .execute(&pool)
    .await?;
    assert!(provider
        .start_code_task(
            &env.project_id.to_string(),
            &act_id.to_string(),
            "",
            &repo_id.to_string(),
            None
        )
        .await
        .is_err());
    let run_id = provider
        .start_code_task(
            &env.project_id.to_string(),
            &act_id.to_string(),
            "PullRequest",
            &repo_id.to_string(),
            Some("Add regression test"),
        )
        .await?;
    assert!(Uuid::parse_str(&run_id).is_ok());
    // Duplicate active run refused!
    assert!(provider
        .start_code_task(
            &env.project_id.to_string(),
            &act_id.to_string(),
            "PullRequest",
            &repo_id.to_string(),
            None
        )
        .await
        .is_err());

    // AI disabled refusal
    mock_llm.enabled.store(false, Ordering::SeqCst);
    assert!(provider
        .generate_draft(&DraftRequest {
            project_id: env.project_id.to_string(),
            kind: DraftKind::AlertNote,
            record_id: alert_id.to_string(),
            record_title: "T".to_string(),
            template: None,
            reader: InteractionProps::root(),
            llm_provider_id: None,
        })
        .await
        .is_err());

    // 2. call_transcripts/removal.rs: calls_with_transcripts, remove_by_person, take_back_deleted_call, remove_for_removed_sign_ins!
    sqlx::query(
        r#"INSERT INTO "IncidentVideoCall" ("_id", "version", "projectId", "incidentId",
             "provider", "joinUrl", "title", "transcript", "transcriptSource",
             "transcriptAddedAt", "callSummaryStatus")
           VALUES ($1, 1, $2, $3, 'Zoom', 'https://zoom.us/j/2', 'Deleted Call',
                   '00:01 Alice: hi', 'Upload', $4, 'Ready')"#,
    )
    .bind(call_del_id)
    .bind(env.project_id)
    .bind(inc_id)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentVideoCall" ("_id", "version", "projectId", "incidentId",
             "provider", "joinUrl", "title", "transcript", "transcriptSource",
             "transcriptAddedAt", "transcriptSignInAccountId", "transcriptSignInRemovedAt",
             "callSummaryStatus", "callSummaryPosts")
           VALUES ($1, 1, $2, $3, 'Zoom', 'https://zoom.us/j/3', 'SignIn Removed Call',
                   '00:01 Alice: hi', $4, $5, 'acct-gone', $5, 'Ready', $6)"#,
    )
    .bind(call_rm_signin)
    .bind(env.project_id)
    .bind(inc_id)
    .bind(PROVIDER_SOURCE)
    .bind(now)
    .bind(json!({"version": 1, "posts": []}))
    .execute(&pool)
    .await?;

    let with_tr = calls_with_transcripts(&pool, &[call_id, call_del_id]).await?;
    assert_eq!(with_tr.len(), 2);

    let transcripts = CallTranscripts::new(
        pool.clone(),
        Arc::clone(&service),
        CallTranscriptParts {
            ai: Arc::new(ReferenceAiDraftProvider),
            tokens: Arc::new(DummyTokens),
            providers: TranscriptProviders::at("https://graph.microsoft.test"),
            messaging: Arc::new(NotPortedWorkspaceMessaging),
            posts: WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service)),
        },
    );
    let outcome = transcripts
        .remove_by_person(call_id, Some(&env.user_id.to_string()))
        .await?;
    assert!(outcome.removed);
    // Second call is a no-op
    let outcome2 = transcripts.remove_by_person(call_id, None).await?;
    assert!(!outcome2.removed);

    if let Some(del_call) = with_tr.iter().find(|c| c.id() == call_del_id) {
        transcripts
            .take_back_deleted_call(del_call, Some(&env.user_id.to_string()))
            .await;
    }
    let removed_signins = transcripts.remove_for_removed_sign_ins(|| true).await?;
    assert_eq!(removed_signins, 1);
    Ok(())
}

#[tokio::test]
async fn wave5_monitor_pause_precedence_and_alert_flapping_grouping_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let env = seed_env(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();

    // 1. monitor_pause.rs: two overlapping incidents (Offline + Degraded) + Maintenance hold & release + sync_monitors + give_monitors_back!
    let inc_down = Uuid::new_v4();
    let inc_deg = Uuid::new_v4();
    for (num, (iid, title, change_ms)) in [
        (inc_down, "Outage", env.mon_down),
        (inc_deg, "Degradation", env.mon_degraded),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                 "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
                 "incidentNumberWithPrefix", "declaredAt", "changeMonitorStatusToId",
                 "pauseMonitoring")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, TRUE)"#,
        )
        .bind(iid)
        .bind(env.project_id)
        .bind(title)
        .bind(format!("mp-{}-{}", num, &iid.to_string()[..6]))
        .bind(env.inc_created)
        .bind(env.inc_sev1)
        .bind((num + 1) as i32)
        .bind(format!("INC-{}", num + 1))
        .bind(now)
        .bind(change_ms)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(iid)
            .bind(env.monitor_id)
            .execute(&pool)
            .await?;
    }

    let root = InteractionProps::root();
    apply_monitors_on_incident_create(&service, &pool, env.project_id, inc_down, Some(now), &root)
        .await?;
    apply_monitors_on_incident_create(&service, &pool, env.project_id, inc_deg, Some(now), &root)
        .await?;
    let paused: bool = sqlx::query_scalar(
        r#"SELECT "disableActiveMonitoringBecauseOfManualIncident"
           FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(env.monitor_id)
    .fetch_one(&pool)
    .await?;
    assert!(paused);
    let timeline_statuses: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorStatusId" FROM "MonitorStatusTimeline"
           WHERE "monitorId" = $1 ORDER BY "createdAt" ASC"#,
    )
    .bind(env.monitor_id)
    .fetch_all(&pool)
    .await?;
    assert!(timeline_statuses.contains(&env.mon_down));

    // Maintenance starts and takes over monitor status!
    let sm_ongoing = Uuid::new_v4();
    let sm_ended = Uuid::new_v4();
    let sm_id = Uuid::new_v4();
    for (sid, name, ord, is_on, is_end) in [
        (sm_ongoing, "Ongoing", 1, true, false),
        (sm_ended, "Ended", 2, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name",
                 "slug", "color", "order", "isOngoingState", "isEndedState")
               VALUES ($1, 1, $2, $3, $4, '#0000ff', $5, $6, $7)"#,
        )
        .bind(sid)
        .bind(env.project_id)
        .bind(name)
        .bind(format!("smp-{}", &sid.to_string()[..8]))
        .bind(ord)
        .bind(is_on)
        .bind(is_end)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug",
             "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "changeMonitorStatusToId")
           VALUES ($1, 1, $2, 'Maint Hold', $3, $4, $5, $6, $7)"#,
    )
    .bind(sm_id)
    .bind(env.project_id)
    .bind(format!("smh-{}", &sm_id.to_string()[..8]))
    .bind(sm_ongoing)
    .bind(now)
    .bind(now + ChronoDuration::hours(1))
    .bind(env.mon_maint)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId")
           VALUES ($1, $2)"#,
    )
    .bind(sm_id)
    .bind(env.monitor_id)
    .execute(&pool)
    .await?;
    hold_monitors_in_maintenance(&service, &pool, env.project_id, sm_id, &[env.monitor_id]).await?;
    // End maintenance -> hands back to open Offline incident!
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance" SET "currentScheduledMaintenanceStateId" = $2 WHERE "_id" = $1"#,
    )
    .bind(sm_id)
    .bind(sm_ended)
    .execute(&pool)
    .await?;
    release_monitors_on_maintenance_end(&service, &pool, env.project_id, sm_id).await?;

    // Resolve inc_down -> monitor steps down to Degraded (still held by inc_deg)!
    sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $2 WHERE "_id" = $1"#)
        .bind(inc_down)
        .bind(env.inc_resolved)
        .execute(&pool)
        .await?;
    release_monitors_on_incident_resolve(&service, &pool, env.project_id, inc_down, now, None)
        .await?;
    sync_monitors(&service, &pool, env.project_id, &[env.monitor_id]).await?;

    // Resolve inc_deg -> monitor returns to Operational & unpaused!
    sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $2 WHERE "_id" = $1"#)
        .bind(inc_deg)
        .bind(env.inc_resolved)
        .execute(&pool)
        .await?;
    release_monitors_on_incident_resolve(&service, &pool, env.project_id, inc_deg, now, None)
        .await?;
    give_monitors_back(
        &service,
        &pool,
        env.project_id,
        &[env.monitor_id],
        LetGo::Incident {
            starts_at: Some(now),
        },
    )
    .await?;
    let paused_after: bool = sqlx::query_scalar(
        r#"SELECT "disableActiveMonitoringBecauseOfManualIncident" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(env.monitor_id)
    .fetch_one(&pool)
    .await?;
    assert!(!paused_after);

    // 2. AlertGroupingRule with ALL groupBy dimensions + flapping detection + reopen window!
    let grp_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertGroupingRule" ("_id", "version", "projectId", "name", "priority",
             "isEnabled", "groupByMonitor", "groupBySeverity", "groupByAlertTitle",
             "groupByAlertLabels", "groupByMonitorLabels", "groupByConnectedServices",
             "groupByAffectedResource", "groupBySeriesFingerprint",
             "enableTimeWindow", "timeWindowMinutes", "enableReopenWindow", "reopenWindowMinutes",
             "enableFlappingDetection", "flappingAlertCountThreshold", "flappingWindowMinutes",
             "flappingCooldownMinutes", "episodeTitleTemplate", "suppressAlertNotifications")
           VALUES ($1, 1, $2, 'All Dimensions Flapping', 1, TRUE,
                   TRUE, TRUE, TRUE, TRUE, TRUE, TRUE, TRUE, TRUE,
                   TRUE, 60, TRUE, 30, TRUE, 2, 15, 15, 'Ep: {{alertTitle}}', TRUE)"#,
    )
    .bind(grp_rule_id)
    .bind(env.project_id)
    .execute(&pool)
    .await?;

    let mut ep_id_opt = None;
    for i in 1..=3 {
        let aid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
                 "alertSeverityId", "monitorId", "alertNumber", "alertNumberWithPrefix",
                 "seriesFingerprint")
               VALUES ($1, 1, $2, 'Flapping Alert', $3, $4, $5, $6, $7, 'fp-1')"#,
        )
        .bind(aid)
        .bind(env.project_id)
        .bind(env.alert_created)
        .bind(env.alert_sev)
        .bind(env.monitor_id)
        .bind(i)
        .bind(format!("ALT-F{i}"))
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "AlertLabel" ("alertId", "labelId") VALUES ($1, $2)"#)
            .bind(aid)
            .bind(env.label_id)
            .execute(&pool)
            .await?;

        let (outcome, suppressed) = group_record_in_postgres_with_options(
            &service,
            &pool,
            SECRET,
            EpisodeKind::Alert,
            env.project_id,
            aid,
        )
        .await?;
        assert!(suppressed);
        match outcome {
            GroupingOutcome::CreatedEpisode { episode_id, .. } => {
                ep_id_opt = Some(episode_id);
            }
            GroupingOutcome::AddedToExistingEpisode { episode_id, .. } => {
                assert_eq!(Some(episode_id), ep_id_opt);
            }
            other => return Err(format!("unexpected grouping outcome: {other:?}").into()),
        }
    }
    assert!(ep_id_opt.is_some());
    Ok(())
}
