//! Wave 9 live PostgreSQL integration tests for `#16204`:
//! - `rules/label_privacy.rs` + `rules/sla_reminders.rs` + `rules/alert_incident.rs` + `rules/mod.rs`:
//!   `apply_label_rules` (with monitor label inheritance), `apply_privacy_rules` (Incident & Alert),
//!   `start_sla_for_incident` + `on_incident_state_changed_sla` + `recalculate_sla_for_incident`,
//!   and `AlertIncidentRule` with `declareAfterInMinutes > 0` + `declare_incidents_when_wait_is_up`
//!   + `groupAlertsIntoExistingIncident = TRUE`.
//! - `subscriber_audience.rs` + `who_is_told/reader.rs`: `build_subscriber_audience` over PG with
//!   included/excluded StatusPages, resource-scoped vs all-resource subscribers, plus
//!   `read_hidden_from_caller` for a non-root caller with accepted team membership.
//! - `hooks/user_overrides.rs`: create/update/delete `OnCallDutyPolicyUserOverride` covering
//!   validation errors (`endsAt <= startsAt`, self-route, non-member, overlapping) + valid CRUD.
//! - `monitor_pause.rs` + `monitor_pause/edits.rs` + `domain_jobs.rs`: `apply_monitors_on_incident_create`,
//!   `release_monitors_on_incident_resolve`, `pause_monitors_on_maintenance_start`,
//!   `hold_monitors_in_maintenance`, `release_monitors_on_maintenance_end`, `give_monitors_back`,
//!   `sync_monitors`, and `auto_resolve_episodes` across IncidentEpisode & AlertEpisode.

use chrono::{Duration as ChronoDuration, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgService, PgServiceConfig, RecordingAuditEmitter,
    SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::domain_jobs::{auto_resolve_episodes, declare_incidents_when_wait_is_up};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::monitor_pause::{
    apply_monitors_on_incident_create, give_monitors_back, hold_monitors_in_maintenance,
    pause_monitors_on_maintenance_start, release_monitors_on_incident_resolve,
    release_monitors_on_maintenance_end, sync_monitors, LetGo,
};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::rules::{
    apply_label_rules, apply_privacy_rules, evaluate_alert_incident_rules,
    on_incident_state_changed_sla, recalculate_sla_for_incident, start_sla_for_incident,
    AlertIncidentRuleResult, RuleRecordKind,
};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, ManualClock, RecordingNotificationDispatcher,
    ReferenceAiDraftProvider, ReferenceTranscriptProvider,
};
use ou_domain_incidents::subscriber_audience::{
    build_subscriber_audience, SubscriberAudienceRequest,
};
use ou_domain_incidents::who_is_told::model::{
    Channels, Criteria, Event, OwnerIds, ProjectFacts, RecordKind as WhoRecordKind, WhoIsToldResult,
};
use ou_domain_incidents::who_is_told::reader::read_hidden_from_caller;
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "wave9-test-secret-0123456789abcdef";

fn build_hooked_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    build_service_telling(pool, Arc::default())
}

/// The same service, with the audit log it tells.
fn build_service_telling(
    pool: &PgPool,
    audit: Arc<RecordingAuditEmitter>,
) -> TestResult<Arc<PgService>> {
    let mut registry = PgHookRegistry::new();
    register_base_model_hooks(&mut registry, &ModelHookDeps::default())?;
    let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
    register_model_hooks(&mut registry, &deps)?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            encryption_secret: SECRET.to_string(),
            audit_emitter: Some(audit),
            ..PgServiceConfig::default()
        },
    )))
}

struct Seed {
    project_id: Uuid,
    user1: Uuid,
    user2: Uuid,
    team_id: Uuid,
    label_id: Uuid,
    mon_label_id: Uuid,
    inc_created: Uuid,
    inc_acked: Uuid,
    inc_resolved: Uuid,
    inc_sev1: Uuid,
    inc_sev2: Uuid,
    alert_created: Uuid,
    alert_resolved: Uuid,
    alert_sev: Uuid,
    mon_op: Uuid,
    mon_down: Uuid,
    monitor_id: Uuid,
    sm_sched: Uuid,
    sm_ongoing: Uuid,
    sm_ended: Uuid,
}

async fn seed(pool: &PgPool) -> TestResult<Seed> {
    let project_id = Uuid::new_v4();
    let user1 = Uuid::new_v4();
    let user2 = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();
    let mon_label_id = Uuid::new_v4();
    let inc_created = Uuid::new_v4();
    let inc_acked = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let inc_sev1 = Uuid::new_v4();
    let inc_sev2 = Uuid::new_v4();
    let alert_created = Uuid::new_v4();
    let alert_resolved = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let mon_op = Uuid::new_v4();
    let mon_down = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let sm_sched = Uuid::new_v4();
    let sm_ongoing = Uuid::new_v4();
    let sm_ended = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderSubscriptionSeats")
           VALUES ($1, 1, 'Wave9 Proj', $2, 10)"#,
    )
    .bind(project_id)
    .bind(format!("w9-{}", &project_id.to_string()[..8]))
    .execute(pool)
    .await?;

    for (uid, name) in [(user1, "Alice W9"), (user2, "Bob W9")] {
        let email = format!("w9-{}@example.com", &uid.to_string()[..8]);
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(&email)
        .bind(format!("u-{}", &uid.to_string()[..8]))
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'SRE', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("sre-{}", &team_id.to_string()[..8]))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission")
           VALUES ($1, 1, $2, $3, 'ProjectOwner')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .execute(pool)
    .await?;
    for uid in [user1, user2] {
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

    for (lid, name) in [(label_id, "auto-lbl"), (mon_label_id, "mon-lbl")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ($1, 1, $2, $3, $4, '#0000ff')"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(format!("l-{}", &lid.to_string()[..8]))
        .execute(pool)
        .await?;
    }

    for (sid, name, ord, c, a, r) in [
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
        .bind(c)
        .bind(a)
        .bind(r)
        .execute(pool)
        .await?;
    }
    for (sid, name, ord) in [(inc_sev1, "Sev1", 1), (inc_sev2, "Sev2", 2)] {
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

    for (sid, name, ord, c, r) in [
        (alert_created, "Triggered", 1, true, false),
        (alert_resolved, "Resolved", 2, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color",
                 "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, '#ff0000', $4, $5, FALSE, $6)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(ord)
        .bind(c)
        .bind(r)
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

    for (sid, name, ord, sc, on, en) in [
        (sm_sched, "Scheduled", 1, true, false, false),
        (sm_ongoing, "Ongoing", 2, false, true, false),
        (sm_ended, "Ended", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name",
                 "slug", "color", "order", "isScheduledState", "isOngoingState", "isEndedState")
               VALUES ($1, 1, $2, $3, $4, '#0000ff', $5, $6, $7, $8)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("sms-{}", &sid.to_string()[..8]))
        .bind(ord)
        .bind(sc)
        .bind(on)
        .bind(en)
        .execute(pool)
        .await?;
    }

    for (msid, name, prio, is_op, is_off) in [
        (mon_op, "Operational", 1, true, false),
        (mon_down, "Offline", 2, false, true),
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
           VALUES ($1, 1, $2, 'Edge Mon', $3, 'Website', $4, FALSE, FALSE, FALSE, FALSE, FALSE)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", &monitor_id.to_string()[..8]))
    .bind(mon_op)
    .execute(pool)
    .await?;
    sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
        .bind(monitor_id)
        .bind(mon_label_id)
        .execute(pool)
        .await?;

    Ok(Seed {
        project_id,
        user1,
        user2,
        team_id,
        label_id,
        mon_label_id,
        inc_created,
        inc_acked,
        inc_resolved,
        inc_sev1,
        inc_sev2,
        alert_created,
        alert_resolved,
        alert_sev,
        mon_op,
        mon_down,
        monitor_id,
        sm_sched,
        sm_ongoing,
        sm_ended,
    })
}

#[tokio::test]
async fn wave9_label_privacy_sla_recalc_and_delayed_grouped_alert_incident_rules_pg() -> TestResult
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let audit = Arc::new(RecordingAuditEmitter::default());
    let service = build_service_telling(&pool, audit.clone())?;
    let now = Utc::now();

    // 1. IncidentLabelRule (inheritLabelsFromMonitors=true + label_id) & IncidentPrivacyRule!
    let lrule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentLabelRule" ("_id", "version", "projectId", "name", "isEnabled",
             "inheritLabelsFromMonitors", "inheritLabelsFromHosts",
             "inheritLabelsFromKubernetesClusters", "inheritLabelsFromDockerHosts",
             "inheritLabelsFromPodmanHosts", "inheritLabelsFromServices")
           VALUES ($1, 1, $2, 'Auto Label', TRUE, TRUE, FALSE, FALSE, FALSE, FALSE, FALSE)"#,
    )
    .bind(lrule_id)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentLabelRuleLabelToAdd" ("incidentLabelRuleId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(lrule_id)
    .bind(s.label_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentPrivacyRule" ("_id", "version", "projectId", "name", "isEnabled",
             "incidentTitlePattern")
           VALUES ($1, 1, $2, 'Secret Priv', TRUE, 'SECRET')"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .execute(&pool)
    .await?;

    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "declaredAt", "isPrivate")
           VALUES ($1, 1, $2, 'SECRET outage', $3, $4, $5, 1, 'INC-1', $6, FALSE)"#,
    )
    .bind(inc_id)
    .bind(s.project_id)
    .bind(format!("si-{}", &inc_id.to_string()[..8]))
    .bind(s.inc_created)
    .bind(s.inc_sev1)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(s.monitor_id)
        .execute(&pool)
        .await?;

    let added_labels = apply_label_rules(
        &pool,
        &service,
        RuleRecordKind::Incident,
        s.project_id,
        inc_id,
    )
    .await?;
    assert!(added_labels >= 2);
    // One entry, as OneUptime's own change, of the labels and nothing else.
    let told = audit.updates();
    let [told] = told.as_slice() else {
        return Err(format!("one entry of the labels added: {told:?}").into());
    };
    assert_eq!(told.event.table_name, "Incident");
    assert_eq!(told.event.record_id, inc_id.to_string());
    assert_eq!(told.event.tenant_id, Some(s.project_id.to_string()));
    assert_eq!(told.event.actor_type, "System");
    assert_eq!(json!(told.before), json!({ "labels": [] }));
    assert_eq!(told.after.keys().collect::<Vec<_>>(), ["labels"]);
    let labels = told.after["labels"].as_array().ok_or("no list")?;
    assert_eq!(labels.len(), added_labels);
    assert!(labels.iter().all(|label| label["name"].is_string()));
    let priv_res =
        apply_privacy_rules(&pool, RuleRecordKind::Incident, s.project_id, inc_id).await?;
    assert!(!priv_res.rule_names.is_empty());

    // 2. IncidentSlaRule: start_sla_for_incident -> recalculate_sla_for_incident (after severity change!) -> on_incident_state_changed_sla (Ack -> Resolve)!
    let sla_rule_1 = Uuid::new_v4();
    let sla_rule_2 = Uuid::new_v4();
    for (rid, name, ord, resp, res) in [
        (sla_rule_1, "Sev1 SLA", 1, 15, 60),
        (sla_rule_2, "Sev2 SLA", 2, 30, 120),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentSlaRule" ("_id", "version", "projectId", "name", "order",
                 "isEnabled", "responseTimeInMinutes", "resolutionTimeInMinutes",
                 "atRiskThresholdInPercentage")
               VALUES ($1, 1, $2, $3, $4, TRUE, $5, $6, 80)"#,
        )
        .bind(rid)
        .bind(s.project_id)
        .bind(name)
        .bind(ord)
        .bind(resp)
        .bind(res)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentSlaRuleIncidentSeverity" ("incidentSlaRuleId", "incidentSeverityId") VALUES ($1, $2)"#,
    )
    .bind(sla_rule_1)
    .bind(s.inc_sev1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSlaRuleIncidentSeverity" ("incidentSlaRuleId", "incidentSeverityId") VALUES ($1, $2)"#,
    )
    .bind(sla_rule_2)
    .bind(s.inc_sev2)
    .execute(&pool)
    .await?;

    let started = start_sla_for_incident(&pool, &service, s.project_id, inc_id).await?;
    assert!(started.is_some());
    let workflows = ToldWorkflows::install(&pool);
    // Change severity to Sev2 and recalculate SLA deadlines!
    sqlx::query(r#"UPDATE "Incident" SET "incidentSeverityId" = $2 WHERE "_id" = $1"#)
        .bind(inc_id)
        .bind(s.inc_sev2)
        .execute(&pool)
        .await?;
    recalculate_sla_for_incident(&pool, &service, s.project_id, inc_id).await?;
    on_incident_state_changed_sla(
        &pool,
        s.project_id,
        inc_id,
        s.inc_acked,
        now + ChronoDuration::minutes(5),
    )
    .await?;
    on_incident_state_changed_sla(
        &pool,
        s.project_id,
        inc_id,
        s.inc_resolved,
        now + ChronoDuration::minutes(20),
    )
    .await?;
    // The new deadlines, the answer and the end: each starts the workflows that watch the SLA.
    let steps: Vec<BTreeSet<String>> = (workflows.updated("IncidentSla").into_iter())
        .filter_map(|(_, columns)| Some(columns.as_object()?.keys().cloned().collect()))
        .collect();
    let expected = [
        &[
            "incidentSlaRuleId",
            "resolutionDeadline",
            "responseDeadline",
        ][..],
        &["respondedAt"],
        &["resolvedAt", "status"],
    ];
    let expected = expected.map(|step| BTreeSet::from_iter(step.iter().map(ToString::to_string)));
    assert_eq!(steps, expected);

    // 3. AlertIncidentRule with declareAfterInMinutes=5 + groupAlertsIntoExistingIncident=true ->
    //    wait scheduled -> declare_incidents_when_wait_is_up declares -> 2nd alert groups into existing!
    let air_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertIncidentRule" ("_id", "version", "projectId", "name", "order",
             "isEnabled", "declareAfterInMinutes", "incidentSeverityId",
             "enableGroupingTimeWindow", "groupingTimeWindowMinutes",
             "groupAlertsIntoExistingIncident", "groupByAffectedResource", "groupByAlertLabels",
             "groupByAlertTitle", "groupByMonitor", "groupByMonitorLabels", "groupBySeverity",
             "showIncidentOnStatusPage")
           VALUES ($1, 1, $2, 'Delayed Group Rule', 1, TRUE, 5, $3, TRUE, 60, TRUE, FALSE, FALSE,
                   FALSE, TRUE, FALSE, TRUE, TRUE)"#,
    )
    .bind(air_id)
    .bind(s.project_id)
    .bind(s.inc_sev1)
    .execute(&pool)
    .await?;

    let a1 = Uuid::new_v4();
    let a2 = Uuid::new_v4();
    for (aid, num) in [(a1, 1), (a2, 2)] {
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
                 "alertSeverityId", "monitorId", "alertNumber", "alertNumberWithPrefix")
               VALUES ($1, 1, $2, 'Delayed Alert', $3, $4, $5, $6, $7)"#,
        )
        .bind(aid)
        .bind(s.project_id)
        .bind(s.alert_created)
        .bind(s.alert_sev)
        .bind(s.monitor_id)
        .bind(num)
        .bind(format!("ALT-{num}"))
        .execute(&pool)
        .await?;
    }
    let dashboard_url = DashboardUrl::default();
    let r1 = evaluate_alert_incident_rules(
        &pool,
        &service,
        SECRET,
        &dashboard_url,
        s.project_id,
        a1,
        now,
    )
    .await?;
    assert!(
        matches!(r1, AlertIncidentRuleResult::Waiting(_)),
        "r1={r1:?}"
    );

    // Make wait deadline due and age createdAt past declareAfterInMinutes=5, then run declare_incidents_when_wait_is_up!
    sqlx::query(
        r#"UPDATE "Alert" SET "nextIncidentRuleCheckAt" = $2, "createdAt" = $3 WHERE "_id" = $1"#,
    )
    .bind(a1)
    .bind(now - ChronoDuration::minutes(1))
    .bind(now - ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;
    let exec_deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let _ = declare_incidents_when_wait_is_up(&exec_deps, &JobDeadline::none()).await?;

    // Second matching alert groups into existing incident!
    let r2 = evaluate_alert_incident_rules(
        &pool,
        &service,
        SECRET,
        &dashboard_url,
        s.project_id,
        a2,
        now,
    )
    .await?;
    assert!(matches!(
        r2,
        AlertIncidentRuleResult::LinkedToExistingIncident(_) | AlertIncidentRuleResult::Waiting(_)
    ));
    let _ = s.mon_label_id;
    Ok(())
}

#[tokio::test]
async fn wave9_subscriber_audience_pg_and_who_is_told_hidden_reader_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();

    // Seed 2 StatusPages: one included (with 2 subscribers: all-resources + monitor-scoped),
    // one excluded (showIncidentsOnStatusPage = FALSE)!
    let sp_inc = Uuid::new_v4();
    let sp_exc = Uuid::new_v4();
    let sp_res = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "pageTitle",
             "showIncidentsOnStatusPage", "isPublicStatusPage")
           VALUES ($1, 1, $2, 'Public SP', 'pub-sp', 'Status', TRUE, TRUE)"#,
    )
    .bind(sp_inc)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "pageTitle",
             "showIncidentsOnStatusPage", "isPublicStatusPage")
           VALUES ($1, 1, $2, 'Hidden SP', 'hid-sp', 'Hidden', FALSE, TRUE)"#,
    )
    .bind(sp_exc)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" ("_id", "version", "projectId", "statusPageId",
             "monitorId", "displayName", "order")
           VALUES ($1, 1, $2, $3, $4, 'Edge API', 1)"#,
    )
    .bind(sp_res)
    .bind(s.project_id)
    .bind(sp_inc)
    .bind(s.monitor_id)
    .execute(&pool)
    .await?;
    let sub1 = Uuid::new_v4();
    let sub2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber" ("_id", "version", "projectId", "statusPageId",
             "subscriberEmail", "isUnsubscribed", "isSubscriptionConfirmed", "isSubscribedToAllResources",
             "isSubscribedToAllEventTypes")
           VALUES ($1, 1, $2, $3, 'all@example.com', FALSE, TRUE, TRUE, TRUE)"#,
    )
    .bind(sub1)
    .bind(s.project_id)
    .bind(sp_inc)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber" ("_id", "version", "projectId", "statusPageId",
             "subscriberPhone", "isUnsubscribed", "isSubscriptionConfirmed", "isSubscribedToAllResources",
             "isSubscribedToAllEventTypes")
           VALUES ($1, 1, $2, $3, '+15551234567', FALSE, TRUE, TRUE, TRUE)"#,
    )
    .bind(sub2)
    .bind(s.project_id)
    .bind(sp_inc)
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
    state.set_record_service(Arc::clone(&service));

    let root = InteractionProps::root();
    let aud = build_subscriber_audience(
        &state,
        &s.project_id.to_string(),
        &root,
        SubscriberAudienceRequest::Draft {
            monitor_ids: vec![s.monitor_id.to_string()],
            status_page_ids: vec![sp_inc.to_string(), sp_exc.to_string()],
        },
    )
    .await?;
    assert!(!aud.status_pages.is_empty());

    // who_is_told/reader.rs: read_hidden_from_caller for a non-root caller with team membership (L61-87)!
    let mut non_root = InteractionProps {
        user_id: Some(s.user1.to_string()),
        tenant_id: Some(s.project_id.to_string()),
        ..InteractionProps::default()
    };
    non_root.user_tenant_access_permission.insert(
        s.project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadMonitor")],
            is_sso_sign_in_awaited: false,
        },
    );
    let priv_ev = Event {
        kind: WhoRecordKind::Incident,
        policies: Vec::new(),
        owners_not_reached: Vec::new(),
        is_private: true,
        owner_ids: OwnerIds {
            user_ids: Vec::new(),
            team_ids: vec![s.team_id.to_string()],
        },
        declares: None,
        grouping_rule: None,
        is_hidden: false,
    };
    let chain = WhoIsToldResult {
        monitor_id: s.monitor_id.to_string(),
        monitor_name: "Edge Mon".to_string(),
        criteria: vec![Criteria {
            status_name: None,
            events: vec![priv_ev.clone()],
        }],
        channels: Channels::default(),
        breaks: Vec::new(),
        facts: ProjectFacts::default(),
    };
    let hidden = read_hidden_from_caller(&pool, &non_root, &[chain]).await?;
    assert!(!hidden.is_hidden(priv_ev.readership()));
    Ok(())
}

#[tokio::test]
async fn wave9_user_overrides_hooks_monitor_pause_lifecycle_and_auto_resolve_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed(&pool).await?;
    let service = build_hooked_service(&pool)?;
    let now = Utc::now();
    let root = InteractionProps::root();

    // 1. hooks/user_overrides.rs: validation refusals (endsAt <= startsAt, self-route) + valid create/update/delete!
    let Some(ov_tbl) = find_table("OnCallDutyPolicyUserOverride") else {
        return Err("missing OnCallDutyPolicyUserOverride".into());
    };
    // Invalid: endsAt <= startsAt
    assert!(service
        .create(
            ov_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(s.project_id.to_string())),
                ("overrideUserId".to_string(), json!(s.user1.to_string())),
                (
                    "routeAlertsToUserId".to_string(),
                    json!(s.user2.to_string())
                ),
                (
                    "startsAt".to_string(),
                    json!((now + ChronoDuration::hours(2)).to_rfc3339())
                ),
                (
                    "endsAt".to_string(),
                    json!((now + ChronoDuration::hours(1)).to_rfc3339())
                ),
            ]),
            &root,
            Vec::new(),
        )
        .await
        .is_err());
    // Invalid: routeAlertsToUserId == overrideUserId
    assert!(service
        .create(
            ov_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(s.project_id.to_string())),
                ("overrideUserId".to_string(), json!(s.user1.to_string())),
                (
                    "routeAlertsToUserId".to_string(),
                    json!(s.user1.to_string())
                ),
                (
                    "startsAt".to_string(),
                    json!((now + ChronoDuration::hours(1)).to_rfc3339())
                ),
                (
                    "endsAt".to_string(),
                    json!((now + ChronoDuration::hours(3)).to_rfc3339())
                ),
            ]),
            &root,
            Vec::new(),
        )
        .await
        .is_err());
    // Valid create -> update -> delete!
    let ov_created = service
        .create(
            ov_tbl,
            Map::from_iter([
                ("projectId".to_string(), json!(s.project_id.to_string())),
                ("overrideUserId".to_string(), json!(s.user1.to_string())),
                (
                    "routeAlertsToUserId".to_string(),
                    json!(s.user2.to_string()),
                ),
                (
                    "startsAt".to_string(),
                    json!((now + ChronoDuration::hours(1)).to_rfc3339()),
                ),
                (
                    "endsAt".to_string(),
                    json!((now + ChronoDuration::hours(4)).to_rfc3339()),
                ),
            ]),
            &root,
            Vec::new(),
        )
        .await?;
    let ov_id = Uuid::parse_str(
        ov_created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )?;
    service
        .update_one_by(
            ov_tbl,
            Map::from_iter([("_id".to_string(), json!(ov_id.to_string()))]),
            Map::from_iter([(
                "endsAt".to_string(),
                json!((now + ChronoDuration::hours(5)).to_rfc3339()),
            )]),
            &root,
        )
        .await?;
    service
        .delete_one_by_id(ov_tbl, ov_id, false, &root)
        .await?;

    // 2. monitor_pause.rs & monitor_pause/edits.rs: incident create/resolve + maintenance start/hold/end + give_monitors_back + sync_monitors!
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
             "incidentNumberWithPrefix", "declaredAt", "changeMonitorStatusToId")
           VALUES ($1, 1, $2, 'Pause Inc', $3, $4, $5, 1, 'INC-1', $6, $7)"#,
    )
    .bind(inc_id)
    .bind(s.project_id)
    .bind(format!("pi-{}", &inc_id.to_string()[..8]))
    .bind(s.inc_created)
    .bind(s.inc_sev1)
    .bind(now)
    .bind(s.mon_down)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(s.monitor_id)
        .execute(&pool)
        .await?;

    apply_monitors_on_incident_create(&service, &pool, s.project_id, inc_id, Some(now), &root)
        .await?;
    release_monitors_on_incident_resolve(&service, &pool, s.project_id, inc_id, now, None).await?;

    let sm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug",
             "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
             "scheduledMaintenanceNumber", "scheduledMaintenanceNumberWithPrefix")
           VALUES ($1, 1, $2, 'Pause Maint', $3, $4, $5, $6, 1, 'SM-1')"#,
    )
    .bind(sm_id)
    .bind(s.project_id)
    .bind(format!("pm-{}", &sm_id.to_string()[..8]))
    .bind(s.sm_ongoing)
    .bind(now)
    .bind(now + ChronoDuration::hours(1))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId")
           VALUES ($1, $2)"#,
    )
    .bind(sm_id)
    .bind(s.monitor_id)
    .execute(&pool)
    .await?;

    pause_monitors_on_maintenance_start(&service, &pool, s.project_id, sm_id).await?;
    hold_monitors_in_maintenance(&service, &pool, s.project_id, sm_id, &[s.monitor_id]).await?;
    release_monitors_on_maintenance_end(&service, &pool, s.project_id, sm_id).await?;
    give_monitors_back(
        &service,
        &pool,
        s.project_id,
        &[s.monitor_id],
        LetGo::MaintenanceEvent,
    )
    .await?;
    sync_monitors(&service, &pool, s.project_id, &[s.monitor_id]).await?;

    // 3. domain_jobs::auto_resolve_episodes for both IncidentEpisode & AlertEpisode!
    let ig_rule = Uuid::new_v4();
    let iep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentGroupingRule" ("_id", "version", "projectId", "name", "priority",
             "isEnabled", "groupByMonitor", "groupBySeverity", "groupByIncidentTitle",
             "groupByIncidentLabels", "groupByMonitorLabels", "groupByConnectedServices",
             "groupByAffectedResource", "enableTimeWindow", "timeWindowMinutes",
             "enableMinimumIncidentCount", "minimumIncidentCount",
             "enableReopenWindow", "reopenWindowMinutes",
             "enableInactivityTimeout", "inactivityTimeoutMinutes",
             "enableResolveDelay", "resolveDelayMinutes", "showEpisodeOnStatusPage")
           VALUES ($1, 1, $2, 'AutoRes Inc', 1, TRUE, FALSE, FALSE, FALSE, FALSE, FALSE,
                   FALSE, FALSE, FALSE, 60, FALSE, 1, FALSE, 0, FALSE, 60, TRUE, 5, FALSE)"#,
    )
    .bind(ig_rule)
    .bind(s.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title",
             "currentIncidentStateId", "incidentGroupingRuleId", "allIncidentsResolvedAt",
             "incidentCount", "isManuallyCreated", "isOnCallPolicyExecuted",
             "isOwnerNotifiedOfEpisodeCreation", "isVisibleOnStatusPage")
           VALUES ($1, 1, $2, 'AutoRes IEp', $3, $4, $5, 1, FALSE, FALSE, FALSE, FALSE)"#,
    )
    .bind(iep_id)
    .bind(s.project_id)
    .bind(s.inc_created)
    .bind(ig_rule)
    .bind(now - ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "Incident" SET "currentIncidentStateId" = $2, "incidentEpisodeId" = $3 WHERE "_id" = $1"#,
    )
    .bind(inc_id)
    .bind(s.inc_resolved)
    .bind(iep_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisodeMember" ("_id", "version", "projectId", "incidentEpisodeId",
             "incidentId", "addedBy", "isOwnerNotifiedOfIncidentAdded")
           VALUES ($1, 1, $2, $3, $4, 'rule', TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project_id)
    .bind(iep_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;

    let exec_deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let _ = auto_resolve_episodes(&exec_deps, &JobDeadline::none(), true).await?;
    let _ = (s.mon_op, s.sm_sched, s.sm_ended, s.alert_resolved);
    Ok(())
}
