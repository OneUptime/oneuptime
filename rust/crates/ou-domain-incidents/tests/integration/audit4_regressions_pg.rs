//! Audit Round 4 live PostgreSQL + HTTP + Cache regression tests for `ou-domain-incidents`
//! covering ALL 11 findings:
//! - `A4-T2-01`: Non-root `ScheduledMaintenance` & `HolidayCalendar` updates stage server-owned /
//!   computed columns via `server_set_columns` instead of failing RBAC with `400 BadData`.
//! - `A4-T2-02`: Alerts waiting in the grouping buffer (`minimumAlertCount > 1`) do NOT suppress
//!   notifications or on-call paging.
//! - `A4-T2-03`: `StatusPageVisibility.normalizeWrite` + `row_write_sql` (`"isPrivate" IS NOT TRUE`)
//!   on `Incident` and `IncidentEpisode` updates.
//! - `A4-T2-04`: `MeasurementAndAnalyticsSink` lifecycle callbacks across `Incident`,
//!   `IncidentStateTimeline`, `Alert`, `AlertStateTimeline`, `ScheduledMaintenance`, and
//!   `ScheduledMaintenanceStateTimeline`.
//! - `A4-T2-05`: `Incident` severity/label change evaluates `IncidentOnCallRule`, releases active
//!   AI holds (`release_ai_holds_now`), and gates reminder refresh on real changes only.
//! - `A4-T2-06`: `StartingStage` (`Resolved` / `Acknowledged`) respected on `Incident` & `Alert`
//!   create for grouping, runbooks, alert-incident rules, and Incident SLA.
//! - `A4-T2-08`: `EscalationRule` delete records place of active runs, soft-deletes child targets,
//!   closes scoped time logs, invalidates `OnDutyPoliciesCache`; `EscalationRuleTarget` scopes
//!   time logs, honors `pageNextInRotation`, and refreshes schedule roster + `shiftConfigVersion`.
//! - `A4-T2-09`: Pre-write query pinning & empty `updated_ids`/`deleted_ids` guards across
//!   `ScheduleHooks`, `HolidayCalendarHooks`, `HolidayHooks`, `EscalationRuleTargetHooks`, and
//!   `ScheduledMaintenance`.
//! - `A4-T2-10`: Ongoing `ScheduledMaintenance` locks `changeMonitorStatusToId`, diffs held
//!   monitors & `networkSites` (triggering ancestor rollups), and invalidates
//!   `MAINTENANCE_SUPPRESSION_NAMESPACE` on CRUD & state-timeline changes.
//! - `A4-T5-11`: `LiveNotificationDispatcher` loads full `CustomChannelConfig` (HTTP + MQTT),
//!   dispatches canonical v1 payloads via `send_custom_channel`, updates `deliveryHealth`, and
//!   writes zero rows to project `"WebhookLog"`.
//! - `A4-T2-18`: `Incident` status-page scope update honors
//!   `notifyAddedStatusPagesOfIncidentCreated` (including non-root `server_set_columns` + feed
//!   entry) and `RecordHooks::on_before_update` refuses direct `incidentEpisodeId`/`alertEpisodeId`
//!   writes from project-scoped callers.

use async_trait::async_trait;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::enterprise_features::{EnterpriseFeatures, CUSTOM_NOTIFICATION_CHANNELS_FEATURE};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission, UserType,
};
use ou_domain_core::monitor_status_hooks::register_monitor_status_hooks;
use ou_domain_incidents::custom_channel_actions::CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE;
use ou_domain_incidents::hooks::{
    register_model_hooks, register_monitor_pause_hooks, IncidentAnalyticsMilestone,
    IncidentsHookDeps, MeasuredRecordKind, MeasurementAndAnalyticsSink,
    MAINTENANCE_SUPPRESSION_NAMESPACE, MONITOR_STATUS_LOCKED_AFTER_START_MESSAGE,
    ON_DUTY_POLICIES_CACHE_NAMESPACE,
};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::state::NotificationDispatcher;
use ou_domain_incidents::twilio::InMemoryTwilioAccounts;
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_jobs::PgJobQueue;
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::mqtt_broker::Broker;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "audit4-w3-test-encryption-secret-0123456789";
const DEEP_STACK_BYTES: usize = 2 * 1024 * 1024;

fn on_a_deep_stack<F>(test: fn() -> F) -> TestResult
where
    F: std::future::Future<Output = TestResult> + 'static,
{
    let joined = std::thread::Builder::new()
        .stack_size(DEEP_STACK_BYTES)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { Box::new(e) })?
                .block_on(test())
        })
        .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { Box::new(e) })?
        .join();
    match joined {
        Ok(res) => res,
        Err(_) => Err("test thread panicked".into()),
    }
}

fn tbl(name: &str) -> TestResult<&'static ou_schema_ir::PgTableDescriptor> {
    find_table(name).ok_or_else(|| format!("missing table {name}").into())
}

fn obj(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn id_of(row: &PgRow) -> TestResult<Uuid> {
    let raw = row
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?;
    Ok(Uuid::parse_str(raw)?)
}

fn owner_props(user_id: Uuid, project_id: Uuid) -> InteractionProps {
    let mut tenant_map = HashMap::new();
    tenant_map.insert(
        project_id.to_string().to_lowercase(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    InteractionProps {
        is_root: false,
        is_master_admin: false,
        user_type: UserType::User,
        user_id: Some(user_id.to_string()),
        tenant_id: Some(project_id.to_string()),
        user_global_access_permission: Some(UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        }),
        user_tenant_access_permission: tenant_map,
        current_plan: Some(PlanType::Enterprise),
        ..InteractionProps::public()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AnalyticsCall {
    Refresh {
        kind: MeasuredRecordKind,
        project_id: Uuid,
        record_ids: Vec<Uuid>,
    },
    SeverityChange {
        project_id: Uuid,
        incident_id: Uuid,
        new_severity_id: Uuid,
    },
    Milestone {
        project_id: Uuid,
        incident_id: Uuid,
        milestone: IncidentAnalyticsMilestone,
    },
    Tombstone {
        kind: MeasuredRecordKind,
        project_id: Uuid,
        record_ids: Vec<Uuid>,
    },
}

#[derive(Debug, Default)]
struct RecordingAnalyticsSink {
    calls: Mutex<Vec<AnalyticsCall>>,
}

impl RecordingAnalyticsSink {
    fn snapshot(&self) -> Vec<AnalyticsCall> {
        self.calls.lock().clone()
    }

    fn clear(&self) {
        self.calls.lock().clear();
    }
}

#[async_trait]
impl MeasurementAndAnalyticsSink for RecordingAnalyticsSink {
    async fn refresh_measurements_and_metrics(
        &self,
        _service: &PgService,
        kind: MeasuredRecordKind,
        project_id: Uuid,
        record_ids: &[Uuid],
    ) {
        self.calls.lock().push(AnalyticsCall::Refresh {
            kind,
            project_id,
            record_ids: record_ids.to_vec(),
        });
    }

    async fn record_incident_severity_change(
        &self,
        project_id: Uuid,
        incident_id: Uuid,
        new_severity_id: Uuid,
    ) {
        self.calls.lock().push(AnalyticsCall::SeverityChange {
            project_id,
            incident_id,
            new_severity_id,
        });
    }

    async fn record_incident_milestone_metric(
        &self,
        project_id: Uuid,
        incident_id: Uuid,
        milestone: IncidentAnalyticsMilestone,
    ) {
        self.calls.lock().push(AnalyticsCall::Milestone {
            project_id,
            incident_id,
            milestone,
        });
    }

    async fn tombstone_deleted_records(
        &self,
        kind: MeasuredRecordKind,
        project_id: Uuid,
        record_ids: &[Uuid],
    ) {
        self.calls.lock().push(AnalyticsCall::Tombstone {
            kind,
            project_id,
            record_ids: record_ids.to_vec(),
        });
    }
}

#[derive(Debug)]
struct ActiveCustomChannelFeatures;

impl EnterpriseFeatures for ActiveCustomChannelFeatures {
    fn is_feature_active(&self, feature: &str) -> bool {
        feature == CUSTOM_NOTIFICATION_CHANNELS_FEATURE
    }

    fn is_enterprise_edition(&self) -> bool {
        true
    }
}

#[derive(Debug, Clone)]
struct NoopMailTransport;

#[async_trait]
impl MailTransport for NoopMailTransport {
    fn provider_name(&self) -> &'static str {
        "NoopMock"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        Ok(Some("noop".to_string()))
    }
}

#[derive(Debug, Clone, Default)]
struct NoopMailTransports;

#[async_trait]
impl MailTransports for NoopMailTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<StdDuration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(NoopMailTransport))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(NoopMailTransport)
    }
}

struct CoreSeed {
    project: Uuid,
    user_a: Uuid,
    team: Uuid,
    inc_created: Uuid,
    inc_ack: Uuid,
    inc_resolved: Uuid,
    inc_sev1: Uuid,
    inc_sev3: Uuid,
    alert_ack: Uuid,
    alert_resolved: Uuid,
    alert_sev1: Uuid,
    maint_scheduled: Uuid,
    maint_ongoing: Uuid,
    mon_op: Uuid,
    mon_maint: Uuid,
    mon_down: Uuid,
}

async fn seed_core(pool: &PgPool) -> TestResult<CoreSeed> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = Uuid::new_v4();
    let user_a = Uuid::new_v4();
    let user_b = Uuid::new_v4();
    let team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, 'A4Proj', $2)"#,
    )
    .bind(project)
    .bind(format!("a4-{}", project.simple()))
    .execute(pool)
    .await?;
    sqlx::query(r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug) VALUES ($1, 1, $2, 'Core', $3)"#)
        .bind(team)
        .bind(project)
        .bind(format!("team-{}", team.simple()))
        .execute(pool)
        .await?;
    for (uid, name) in [(user_a, "Ada"), (user_b, "Bo")] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", version, name, email, slug) VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(format!("{name}-{}@example.com", uid.simple()))
        .bind(format!("u-{}", uid.simple()))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team)
        .bind(uid)
        .execute(pool)
        .await?;
    }

    let (inc_created, inc_ack, inc_resolved) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (id, name, ord, c, a, r) in [
        (inc_created, "Created", 1i16, true, false, false),
        (inc_ack, "Acknowledged", 2, false, true, false),
        (inc_resolved, "Resolved", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, $6, $7, $8)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("is-{}", id.simple()))
        .bind(ord)
        .bind(c)
        .bind(a)
        .bind(r)
        .execute(pool)
        .await?;
    }

    let (inc_sev1, inc_sev3) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, name, ord) in [(inc_sev1, "Sev 1", 1i16), (inc_sev3, "Sev 3", 3i16)] {
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order")
               VALUES ($1, 1, $2, $3, $4, '#ef4444', $5)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("sev-{}", id.simple()))
        .bind(ord)
        .execute(pool)
        .await?;
    }

    let (alert_created, alert_ack, alert_resolved) =
        (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (id, name, ord, c, a, r) in [
        (alert_created, "Triggered", 1i16, true, false, false),
        (alert_ack, "Acknowledged", 2, false, true, false),
        (alert_resolved, "Resolved", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", version, "projectId", name, color, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, '#ef4444', $4, $5, $6, $7)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(ord)
        .bind(c)
        .bind(a)
        .bind(r)
        .execute(pool)
        .await?;
    }

    let (alert_sev1, alert_sev3) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, name, ord) in [(alert_sev1, "Critical", 1i16), (alert_sev3, "Minor", 3i16)] {
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", version, "projectId", name, slug, color, "order")
               VALUES ($1, 1, $2, $3, $4, '#f59e0b', $5)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("asev-{}", id.simple()))
        .bind(ord)
        .execute(pool)
        .await?;
    }

    let (maint_scheduled, maint_ongoing, maint_ended) =
        (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (id, name, ord, s, o, e) in [
        (maint_scheduled, "Scheduled", 1i16, true, false, false),
        (maint_ongoing, "Ongoing", 2, false, true, false),
        (maint_ended, "Ended", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" ("_id", version, "projectId", name, slug, color, "order", "isScheduledState", "isOngoingState", "isEndedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, $4, '#3b82f6', $5, $6, $7, $8, FALSE)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("ms-{}", id.simple()))
        .bind(ord)
        .bind(s)
        .bind(o)
        .bind(e)
        .execute(pool)
        .await?;
    }

    let (mon_op, mon_maint, mon_down) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (id, name, prio, is_op) in [
        (mon_op, "Operational", 1i16, true),
        (mon_maint, "Maintenance", 2, false),
        (mon_down, "Down", 3, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", version, "projectId", name, slug, color, priority, "isOperationalState")
               VALUES ($1, 1, $2, $3, $4, '#22c55e', $5, $6)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("mst-{}", id.simple()))
        .bind(prio)
        .bind(is_op)
        .execute(pool)
        .await?;
    }

    Ok(CoreSeed {
        project,
        user_a,
        team,
        inc_created,
        inc_ack,
        inc_resolved,
        inc_sev1,
        inc_sev3,
        alert_ack,
        alert_resolved,
        alert_sev1,
        maint_scheduled,
        maint_ongoing,
        mon_op,
        mon_maint,
        mon_down,
    })
}

fn build_service(
    pool: &PgPool,
    cache: Option<Arc<dyn CacheBackend>>,
    sink: Option<Arc<dyn MeasurementAndAnalyticsSink>>,
) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    let base = ModelHookDeps::default().with_postgres(pool.clone());
    register_base_model_hooks(&mut hooks, &base)?;
    let mut deps = IncidentsHookDeps::new(false)
        .with_postgres(pool.clone())
        .with_encryption_secret(SECRET)
        .with_dashboard_url(DashboardUrl::new(true, "dash.test"));
    if let Some(c) = cache.clone() {
        deps = deps.with_cache(c);
    }
    if let Some(s) = sink {
        deps = deps.with_measurement_and_analytics_sink(s);
    }
    register_model_hooks(&mut hooks, &deps)?;
    register_monitor_status_hooks(
        &mut hooks,
        Arc::new(LocalCacheBackend::new(1_000)),
        DashboardUrl::new(true, "dash.test"),
    )?;
    register_monitor_pause_hooks(&mut hooks, pool)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

async fn insert_monitor(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    status: Uuid,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, $3, $4, 'Manual', $5)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(format!("mon-{}", id.simple()))
    .bind(status)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_status_page(pool: &PgPool, project: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", version, "projectId", name, slug)
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(format!("sp-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_policy(pool: &PgPool, project: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", version, "projectId", name, slug)
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(format!("pol-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

/// Issue #18920: an event that subscribers are not to hear of says so beside "Skipped".
#[tokio::test]
async fn an_event_says_why_subscribers_were_not_told_of_it_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_core(&pool).await?;
    let service = build_service(&pool, None, None)?;
    let starts_at = Utc::now() + Duration::hours(4);
    let mut said = Vec::new();
    for is_told in [false, true] {
        let event = json!({
            "projectId": s.project,
            "title": "DB Upgrade",
            "description": "Routine upgrade",
            "startsAt": starts_at.to_rfc3339(),
            "endsAt": (starts_at + Duration::hours(2)).to_rfc3339(),
            "currentScheduledMaintenanceStateId": s.maint_scheduled,
            "shouldStatusPageSubscribersBeNotifiedOnEventCreated": is_told,
        });
        let create = CreateBy::new(obj(event), owner_props(s.user_a, s.project));
        let created = service
            .create_with(tbl("ScheduledMaintenance")?, create)
            .await?;
        let row: (Option<String>, Option<String>) = sqlx::query_as(
            r#"SELECT "subscriberNotificationStatusOnEventScheduled",
                      "subscriberNotificationStatusMessage"
               FROM "ScheduledMaintenance" WHERE "_id" = $1"#,
        )
        .bind(id_of(&created.record)?)
        .fetch_one(&pool)
        .await?;
        said.push(row);
    }
    let why = "Notifications skipped as subscribers are not to be notified for this scheduled maintenance.";
    assert_eq!(
        said,
        [
            (Some("Skipped".to_string()), Some(why.to_string())),
            (Some("Pending".to_string()), None),
        ]
    );
    Ok(())
}

// ============================================================================
// A4-T2-01: Non-root updates on ScheduledMaintenance & HolidayCalendar stage
// server-owned / computed columns via `server_set_columns` instead of failing RBAC
// ============================================================================

#[tokio::test]
async fn a4_t2_01_non_root_scheduled_maintenance_and_holiday_calendar_updates_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_core(&pool).await?;
    let service = build_service(&pool, None, None)?;
    let non_root = owner_props(s.user_a, s.project);

    // 1. ScheduledMaintenance: non-root edit of startsAt & reminders succeeds and computes
    // `nextSubscriberNotificationBeforeTheEventAt` via server_set_columns.
    let starts_at = Utc::now() + Duration::hours(4);
    let ends_at = starts_at + Duration::hours(2);
    let created = service
        .create_with(
            tbl("ScheduledMaintenance")?,
            CreateBy::new(
                obj(json!({
                    "projectId": s.project,
                    "title": "DB Upgrade",
                    "description": "Routine upgrade",
                    "startsAt": starts_at.to_rfc3339(),
                    "endsAt": ends_at.to_rfc3339(),
                    "currentScheduledMaintenanceStateId": s.maint_scheduled,
                })),
                non_root.clone(),
            ),
        )
        .await?;
    let sm_id = id_of(&created.record)?;

    let new_starts = Utc::now() + Duration::hours(8);
    service
        .update_by(
            tbl("ScheduledMaintenance")?,
            UpdateBy::by_id(
                sm_id,
                obj(json!({
                    "startsAt": new_starts.to_rfc3339(),
                    "endsAt": (new_starts + Duration::hours(2)).to_rfc3339(),
                    "sendSubscriberNotificationsOnBeforeTheEvent": [
                        { "_type": "Recurring", "value": { "intervalType": "Hour", "intervalCount": { "_type": "PositiveNumber", "value": 1 } } }
                    ],
                })),
                non_root.clone(),
            ),
        )
        .await?;

    let next_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "nextSubscriberNotificationBeforeTheEventAt" FROM "ScheduledMaintenance" WHERE "_id" = $1"#,
    )
    .bind(sm_id)
    .fetch_one(&pool)
    .await?;
    let next_at = next_at.ok_or("expected nextSubscriberNotificationBeforeTheEventAt to be set")?;
    let expected = new_starts - Duration::hours(1);
    assert!(
        (next_at - expected).num_seconds().abs() <= 2,
        "expected {expected}, got {next_at}"
    );

    // Client-supplied server-owned column in data MUST still be refused for non-root.
    let err = service
        .update_by(
            tbl("ScheduledMaintenance")?,
            UpdateBy::by_id(
                sm_id,
                obj(json!({
                    "nextSubscriberNotificationBeforeTheEventAt": Utc::now().to_rfc3339()
                })),
                non_root.clone(),
            ),
        )
        .await
        .err();
    assert!(
        matches!(err, Some(DbError::BadData(_))),
        "client writing server-owned column must fail with BadData, got: {err:?}"
    );

    // 2. HolidayCalendar: non-root edit of calendarUrl (set + clear) succeeds and populates
    // derived columns (`calendarHost`, `nextReadAt`, clears `lastRead*` & `contentDigest`).
    let cal_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "HolidayCalendar" ("_id", version, "projectId", name, "lastReadAt", "lastReadError", "lastReadHttpStatus", "contentDigest")
           VALUES ($1, 1, $2, 'US Holidays', NOW(), 'old-err', 500, 'old-digest')"#,
    )
    .bind(cal_id)
    .bind(s.project)
    .execute(&pool)
    .await?;

    service
        .update_by(
            tbl("HolidayCalendar")?,
            UpdateBy::by_id(
                cal_id,
                obj(json!({ "calendarUrl": "https://calendar.example.org/us.ics" })),
                non_root.clone(),
            ),
        )
        .await?;

    let row = sqlx::query(
        r#"SELECT "calendarHost", "lastReadAt", "lastReadError", "lastReadHttpStatus", "contentDigest", "nextReadAt"
           FROM "HolidayCalendar" WHERE "_id" = $1"#,
    )
    .bind(cal_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        row.try_get::<Option<String>, _>("calendarHost")?.as_deref(),
        Some("calendar.example.org")
    );
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("lastReadAt")?
        .is_none());
    assert!(row.try_get::<Option<String>, _>("lastReadError")?.is_none());
    assert!(row
        .try_get::<Option<i32>, _>("lastReadHttpStatus")?
        .is_none());
    assert!(row.try_get::<Option<String>, _>("contentDigest")?.is_none());
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("nextReadAt")?
        .is_some());

    // Clearing calendarUrl also succeeds for non-root and clears calendarHost & nextReadAt.
    service
        .update_by(
            tbl("HolidayCalendar")?,
            UpdateBy::by_id(
                cal_id,
                obj(json!({ "calendarUrl": Value::Null })),
                non_root.clone(),
            ),
        )
        .await?;
    let cleared = sqlx::query(
        r#"SELECT "calendarHost", "nextReadAt" FROM "HolidayCalendar" WHERE "_id" = $1"#,
    )
    .bind(cal_id)
    .fetch_one(&pool)
    .await?;
    assert!(cleared
        .try_get::<Option<String>, _>("calendarHost")?
        .is_none());
    assert!(cleared
        .try_get::<Option<DateTime<Utc>>, _>("nextReadAt")?
        .is_none());

    // Client-supplied computed column `calendarHost` in data MUST still be refused for non-root.
    let err = service
        .update_by(
            tbl("HolidayCalendar")?,
            UpdateBy::by_id(
                cal_id,
                obj(json!({ "calendarHost": "evil.example.com" })),
                non_root,
            ),
        )
        .await
        .err();
    assert!(
        matches!(err, Some(DbError::BadData(_))),
        "client writing computed calendarHost must fail with BadData, got: {err:?}"
    );
    Ok(())
}

// ============================================================================
// A4-T2-02 & A4-T2-06: Waiting alert is NOT suppressed; StartingStage (`Resolved`
// / `Acknowledged`) governs grouping, runbooks, alert-incident rules, & SLA
// ============================================================================

#[test]
fn a4_t2_02_and_06_waiting_alert_not_suppressed_and_starting_stage_create_pg() -> TestResult {
    on_a_deep_stack(a4_t2_02_and_06_body)
}

async fn a4_t2_02_and_06_body() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_core(&pool).await?;
    let service = build_service(&pool, None, None)?;
    let root = InteractionProps::root();

    let pol_id = insert_policy(&pool, s.project, "Primary Policy").await?;
    let mon_wait = insert_monitor(&pool, s.project, "WaitMon", s.mon_op).await?;
    let mon_stage = insert_monitor(&pool, s.project, "StageMon", s.mon_op).await?;

    // Seed Runbook + RunbookRules (Incident + Alert), IncidentSlaRule, AlertIncidentRule.
    let rb_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", version, "projectId", name, slug, "isEnabled")
           VALUES ($1, 1, $2, 'Restart', 'restart', TRUE)"#,
    )
    .bind(rb_id)
    .bind(s.project)
    .execute(&pool)
    .await?;
    for entity in ["Incident", "Alert"] {
        let rr_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "RunbookRule" ("_id", version, "projectId", name, "isEnabled", "triggerEntityType")
               VALUES ($1, 1, $2, $3, TRUE, $4)"#,
        )
        .bind(rr_id)
        .bind(s.project)
        .bind(format!("Runbook {entity}"))
        .bind(entity)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "RunbookRuleRunbook" ("runbookRuleId", "runbookId") VALUES ($1, $2)"#,
        )
        .bind(rr_id)
        .bind(rb_id)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentSlaRule" ("_id", version, "projectId", name, "order", "isEnabled", "responseTimeInMinutes", "resolutionTimeInMinutes")
           VALUES ($1, 1, $2, 'Default SLA', 1, TRUE, 15, 60)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertIncidentRule" ("_id", version, "projectId", name, "order", "isEnabled", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Auto Incident', 1, TRUE, $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project)
    .bind(s.inc_sev1)
    .execute(&pool)
    .await?;

    // AlertGroupingRule for A4-T2-02: minimumAlertCount=2, suppressAlertNotifications=true.
    let wait_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertGroupingRule" ("_id", version, "projectId", name, priority, "isEnabled",
             "alertTitlePattern", "groupByMonitor", "enableTimeWindow",
             "enableMinimumAlertCount", "minimumAlertCount", "suppressAlertNotifications")
           VALUES ($1, 1, $2, 'WaitBufRule', 1, TRUE, 'WaitBuf.*', TRUE, FALSE, TRUE, 2, TRUE)"#,
    )
    .bind(wait_rule)
    .bind(s.project)
    .execute(&pool)
    .await?;

    // A4-T2-02: 1st alert waits in buffer -> NOT suppressed AND schedules its on-call policy!
    let a1 = id_of(
        &service
            .create_with(
                tbl("Alert")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "WaitBuf 1",
                        "monitorId": mon_wait,
                        "alertSeverityId": s.alert_sev1,
                        "onCallDutyPolicies": [pol_id.to_string()],
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let (wk1, ep1, notif1, held1): (Option<String>, Option<Uuid>, bool, Option<DateTime<Utc>>) =
        sqlx::query_as(
            r#"SELECT "groupingWaitKey", "alertEpisodeId",
                      COALESCE("isOwnerNotifiedOfAlertCreation", FALSE),
                      "createdNotificationHeldAt"
               FROM "Alert" WHERE "_id" = $1"#,
        )
        .bind(a1)
        .fetch_one(&pool)
        .await?;
    assert!(wk1.is_some(), "waiting alert must carry groupingWaitKey");
    assert!(ep1.is_none());
    assert!(
        !notif1 && held1.is_none(),
        "waiting alert must NOT be suppressed (A4-T2-02)"
    );
    let runs_a1: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByAlertId" = $1"#,
    )
    .bind(a1)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        runs_a1, 1,
        "waiting alert must still schedule its on-call policy (A4-T2-02)"
    );

    // 2nd alert flushes buffer -> opens episode AND suppresses alert 2 notification/paging!
    let a2 = id_of(
        &service
            .create_with(
                tbl("Alert")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "WaitBuf 2",
                        "monitorId": mon_wait,
                        "alertSeverityId": s.alert_sev1,
                        "onCallDutyPolicies": [pol_id.to_string()],
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let (ep2, notif2): (Option<Uuid>, bool) = sqlx::query_as(
        r#"SELECT "alertEpisodeId", COALESCE("isOwnerNotifiedOfAlertCreation", FALSE)
           FROM "Alert" WHERE "_id" = $1"#,
    )
    .bind(a2)
    .fetch_one(&pool)
    .await?;
    assert!(ep2.is_some(), "2nd alert must open episode");
    assert!(notif2, "grouped alert must suppress created notification");

    // Seed single-alert & single-incident grouping rules for A4-T2-06 StartingStage checks.
    sqlx::query(
        r#"INSERT INTO "IncidentGroupingRule" ("_id", version, "projectId", name, priority, "isEnabled",
             "incidentTitlePattern", "enableTimeWindow", "enableReopenWindow", "reopenWindowMinutes")
           VALUES ($1, 1, $2, 'StageIncRule', 2, TRUE, 'StageInc.*', FALSE, TRUE, 60)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertGroupingRule" ("_id", version, "projectId", name, priority, "isEnabled",
             "alertTitlePattern", "groupByMonitor", "enableTimeWindow", "enableReopenWindow", "reopenWindowMinutes")
           VALUES ($1, 1, $2, 'StageAlertRule', 2, TRUE, 'StageAlert.*', TRUE, FALSE, TRUE, 60)"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project)
    .execute(&pool)
    .await?;

    // A4-T2-06 (Resolved): skips grouping, runbooks, SLA, and AlertIncidentRule!
    let incidents_before: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Incident" WHERE "projectId" = $1"#)
            .bind(s.project)
            .fetch_one(&pool)
            .await?;
    let inc_res = id_of(
        &service
            .create_with(
                tbl("Incident")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "StageInc Resolved",
                        "currentIncidentStateId": s.inc_resolved,
                        "incidentSeverityId": s.inc_sev1,
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let inc_res_ep: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "incidentEpisodeId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_res)
            .fetch_one(&pool)
            .await?;
    let inc_res_rbs: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunbookExecution" WHERE "incidentId" = $1"#)
            .bind(inc_res)
            .fetch_one(&pool)
            .await?;
    let inc_res_sla: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "IncidentSla" WHERE "incidentId" = $1"#)
            .bind(inc_res)
            .fetch_one(&pool)
            .await?;
    assert!(inc_res_ep.is_none(), "resolved incident must skip grouping");
    assert_eq!(inc_res_rbs, 0, "resolved incident must skip runbook rules");
    assert_eq!(inc_res_sla, 0, "resolved incident must skip SLA");

    let alert_res = id_of(
        &service
            .create_with(
                tbl("Alert")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "StageAlert Resolved",
                        "monitorId": mon_stage,
                        "currentAlertStateId": s.alert_resolved,
                        "alertSeverityId": s.alert_sev1,
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let alert_res_ep: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "alertEpisodeId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert_res)
            .fetch_one(&pool)
            .await?;
    let alert_res_rbs: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunbookExecution" WHERE "alertId" = $1"#)
            .bind(alert_res)
            .fetch_one(&pool)
            .await?;
    let incidents_after: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Incident" WHERE "projectId" = $1"#)
            .bind(s.project)
            .fetch_one(&pool)
            .await?;
    assert!(alert_res_ep.is_none(), "resolved alert must skip grouping");
    assert_eq!(alert_res_rbs, 0, "resolved alert must skip runbook rules");
    assert_eq!(
        incidents_after,
        incidents_before + 1,
        "resolved alert must skip AlertIncidentRule (no extra auto-declared incident)"
    );

    // A4-T2-06 (Acknowledged): does NOT open a new episode when none is open,
    // DOES join an existing open episode!
    let inc_ack_solo = id_of(
        &service
            .create_with(
                tbl("Incident")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "StageInc Ack Solo",
                        "currentIncidentStateId": s.inc_ack,
                        "incidentSeverityId": s.inc_sev1,
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let solo_ep: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "incidentEpisodeId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_ack_solo)
            .fetch_one(&pool)
            .await?;
    assert!(
        solo_ep.is_none(),
        "acknowledged incident must NOT open a new episode (may_open_episode = false)"
    );

    // Open an episode via an Open incident, then verify a second Acknowledged incident joins it!
    let inc_open = id_of(
        &service
            .create_with(
                tbl("Incident")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "StageInc Open Founder",
                        "incidentSeverityId": s.inc_sev1,
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let open_ep: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "incidentEpisodeId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_open)
            .fetch_one(&pool)
            .await?;
    let open_ep = open_ep.ok_or("open incident must create episode")?;

    let inc_ack_join = id_of(
        &service
            .create_with(
                tbl("Incident")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "StageInc Ack Joiner",
                        "currentIncidentStateId": s.inc_ack,
                        "incidentSeverityId": s.inc_sev1,
                    })),
                    root,
                ),
            )
            .await?
            .record,
    )?;
    let joined_ep: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "incidentEpisodeId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_ack_join)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        joined_ep,
        Some(open_ep),
        "acknowledged incident must still join an existing open episode"
    );
    Ok(())
}

// ============================================================================
// A4-T2-03: StatusPageVisibility.normalizeWrite + row_write_sql on Incident &
// IncidentEpisode updates
// ============================================================================

#[tokio::test]
async fn a4_t2_03_status_page_visibility_normalize_and_row_write_sql_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_core(&pool).await?;
    let service = build_service(&pool, None, None)?;
    let non_root = owner_props(s.user_a, s.project);

    // Seed public & private Incidents and IncidentEpisodes.
    let inc_priv = id_of(
        &service
            .create_with(
                tbl("Incident")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "Private Inc",
                        "incidentSeverityId": s.inc_sev1,
                        "isPrivate": true,
                        "isVisibleOnStatusPage": true,
                    })),
                    non_root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let inc_pub = id_of(
        &service
            .create_with(
                tbl("Incident")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "Public Inc",
                        "incidentSeverityId": s.inc_sev1,
                        "isPrivate": false,
                        "isVisibleOnStatusPage": false,
                    })),
                    non_root.clone(),
                ),
            )
            .await?
            .record,
    )?;

    // Attempt to set isVisibleOnStatusPage=true WITHOUT sending isPrivate:
    // private incident MUST remain FALSE via row_write_sql; public incident becomes TRUE.
    for id in [inc_priv, inc_pub] {
        service
            .update_by(
                tbl("Incident")?,
                UpdateBy::by_id(
                    id,
                    obj(json!({ "isVisibleOnStatusPage": true })),
                    non_root.clone(),
                ),
            )
            .await?;
    }
    let priv_vis: bool =
        sqlx::query_scalar(r#"SELECT "isVisibleOnStatusPage" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_priv)
            .fetch_one(&pool)
            .await?;
    let pub_vis: bool =
        sqlx::query_scalar(r#"SELECT "isVisibleOnStatusPage" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_pub)
            .fetch_one(&pool)
            .await?;
    assert!(
        !priv_vis,
        "private incident must never become visible via isVisibleOnStatusPage=true"
    );
    assert!(pub_vis, "non-private incident must become visible");

    // Flipping public incident to isPrivate=true (even alongside isVisibleOnStatusPage=true) forces false.
    service
        .update_by(
            tbl("Incident")?,
            UpdateBy::by_id(
                inc_pub,
                obj(json!({ "isPrivate": true, "isVisibleOnStatusPage": true })),
                non_root.clone(),
            ),
        )
        .await?;
    let flipped_vis: bool =
        sqlx::query_scalar(r#"SELECT "isVisibleOnStatusPage" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_pub)
            .fetch_one(&pool)
            .await?;
    assert!(
        !flipped_vis,
        "setting isPrivate=true must normalize isVisibleOnStatusPage=false"
    );

    // Same contract on IncidentEpisode!
    let ep_priv = id_of(
        &service
            .create_with(
                tbl("IncidentEpisode")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "Private Ep",
                        "incidentSeverityId": s.inc_sev1,
                        "isPrivate": true,
                        "isVisibleOnStatusPage": true,
                    })),
                    non_root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let ep_pub = id_of(
        &service
            .create_with(
                tbl("IncidentEpisode")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "Public Ep",
                        "incidentSeverityId": s.inc_sev1,
                        "isPrivate": false,
                        "isVisibleOnStatusPage": false,
                    })),
                    non_root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    for id in [ep_priv, ep_pub] {
        service
            .update_by(
                tbl("IncidentEpisode")?,
                UpdateBy::by_id(
                    id,
                    obj(json!({ "isVisibleOnStatusPage": true })),
                    non_root.clone(),
                ),
            )
            .await?;
    }
    let ep_priv_vis: bool = sqlx::query_scalar(
        r#"SELECT "isVisibleOnStatusPage" FROM "IncidentEpisode" WHERE "_id" = $1"#,
    )
    .bind(ep_priv)
    .fetch_one(&pool)
    .await?;
    let ep_pub_vis: bool = sqlx::query_scalar(
        r#"SELECT "isVisibleOnStatusPage" FROM "IncidentEpisode" WHERE "_id" = $1"#,
    )
    .bind(ep_pub)
    .fetch_one(&pool)
    .await?;
    assert!(
        !ep_priv_vis,
        "private episode must remain invisible on status page"
    );
    assert!(
        ep_pub_vis,
        "public episode must become visible on status page"
    );

    service
        .update_by(
            tbl("IncidentEpisode")?,
            UpdateBy::by_id(
                ep_pub,
                obj(json!({ "isPrivate": true, "isVisibleOnStatusPage": true })),
                non_root,
            ),
        )
        .await?;
    let ep_flipped_vis: bool = sqlx::query_scalar(
        r#"SELECT "isVisibleOnStatusPage" FROM "IncidentEpisode" WHERE "_id" = $1"#,
    )
    .bind(ep_pub)
    .fetch_one(&pool)
    .await?;
    assert!(
        !ep_flipped_vis,
        "setting episode isPrivate=true must normalize visibility to false"
    );
    Ok(())
}

// ============================================================================
// A4-T2-04: MeasurementAndAnalyticsSink callbacks across Incident, Alert,
// ScheduledMaintenance, and all 3 StateTimeline models
// ============================================================================

#[tokio::test]
async fn a4_t2_04_measurement_and_analytics_sink_lifecycle_hooks_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_core(&pool).await?;
    let sink = Arc::new(RecordingAnalyticsSink::default());
    let service = build_service(
        &pool,
        None,
        Some(Arc::clone(&sink) as Arc<dyn MeasurementAndAnalyticsSink>),
    )?;
    let root = InteractionProps::root();

    // 1. Incident create -> initial IncidentStateTimeline triggers refresh(Incident).
    let inc_id = id_of(
        &service
            .create_with(
                tbl("Incident")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "Analytics Inc",
                        "incidentSeverityId": s.inc_sev3,
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    assert!(sink.snapshot().iter().any(|c| matches!(
        c,
        AnalyticsCall::Refresh { kind: MeasuredRecordKind::Incident, project_id, record_ids }
        if *project_id == s.project && record_ids.contains(&inc_id)
    )));
    sink.clear();

    // Incident update: declaredAt + severity + rootCause + postmortemPostedAt.
    let pm_at = Utc::now();
    service
        .update_by(
            tbl("Incident")?,
            UpdateBy::by_id(
                inc_id,
                obj(json!({
                    "declaredAt": (Utc::now() - Duration::minutes(5)).to_rfc3339(),
                    "incidentSeverityId": s.inc_sev1,
                    "rootCause": "Connection pool leak",
                    "postmortemPostedAt": pm_at.to_rfc3339(),
                })),
                root.clone(),
            ),
        )
        .await?;
    let inc_upd_calls = sink.snapshot();
    assert!(inc_upd_calls.iter().any(|c| matches!(
        c,
        AnalyticsCall::Refresh { kind: MeasuredRecordKind::Incident, record_ids, .. }
        if record_ids.contains(&inc_id)
    )));
    assert!(inc_upd_calls.iter().any(|c| matches!(
        c,
        AnalyticsCall::SeverityChange { incident_id, new_severity_id, .. }
        if *incident_id == inc_id && *new_severity_id == s.inc_sev1
    )));
    // The postmortem alone is a milestone: a root cause somebody writes down is none (#17978).
    let milestones: Vec<&AnalyticsCall> = inc_upd_calls
        .iter()
        .filter(|call| matches!(call, AnalyticsCall::Milestone { .. }))
        .collect();
    assert!(
        matches!(
            milestones[..],
            [AnalyticsCall::Milestone {
                incident_id,
                milestone: IncidentAnalyticsMilestone::PostmortemPosted { .. },
                ..
            }] if *incident_id == inc_id
        ),
        "{milestones:?}"
    );
    sink.clear();

    // IncidentStateTimeline create + update + delete.
    let inc_tl_id = id_of(
        &service
            .create_with(
                tbl("IncidentStateTimeline")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "incidentId": inc_id,
                        "incidentStateId": s.inc_ack,
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    assert!(sink.snapshot().iter().any(|c| matches!(
        c,
        AnalyticsCall::Refresh { kind: MeasuredRecordKind::Incident, record_ids, .. }
        if record_ids.contains(&inc_id)
    )));
    sink.clear();

    service
        .update_by(
            tbl("IncidentStateTimeline")?,
            UpdateBy::by_id(
                inc_tl_id,
                // Still after the state before it.
                obj(json!({ "startsAt": Utc::now().to_rfc3339() })),
                root.clone(),
            ),
        )
        .await?;
    assert!(sink.snapshot().iter().any(|c| matches!(
        c,
        AnalyticsCall::Refresh { kind: MeasuredRecordKind::Incident, record_ids, .. }
        if record_ids.contains(&inc_id)
    )));
    sink.clear();

    service
        .delete_by(
            tbl("IncidentStateTimeline")?,
            DeleteBy::by_id(inc_tl_id, root.clone()),
        )
        .await?;
    assert!(sink.snapshot().iter().any(|c| matches!(
        c,
        AnalyticsCall::Refresh { kind: MeasuredRecordKind::Incident, record_ids, .. }
        if record_ids.contains(&inc_id)
    )));
    sink.clear();

    // Incident delete -> tombstone.
    service
        .delete_by(tbl("Incident")?, DeleteBy::by_id(inc_id, root.clone()))
        .await?;
    assert!(sink.snapshot().iter().any(|c| matches!(
        c,
        AnalyticsCall::Tombstone { kind: MeasuredRecordKind::Incident, record_ids, .. }
        if record_ids.contains(&inc_id)
    )));
    sink.clear();

    // 2. Alert create, monitorId update, AlertStateTimeline create/delete, Alert delete tombstone.
    let mon_id = insert_monitor(&pool, s.project, "AnalyticsMon", s.mon_op).await?;
    let alert_id = id_of(
        &service
            .create_with(
                tbl("Alert")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "Analytics Alert",
                        "alertSeverityId": s.alert_sev1,
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    assert!(sink.snapshot().iter().any(|c| matches!(
        c,
        AnalyticsCall::Refresh { kind: MeasuredRecordKind::Alert, record_ids, .. }
        if record_ids.contains(&alert_id)
    )));
    sink.clear();

    service
        .update_by(
            tbl("Alert")?,
            UpdateBy::by_id(alert_id, obj(json!({ "monitorId": mon_id })), root.clone()),
        )
        .await?;
    assert!(sink.snapshot().iter().any(|c| matches!(
        c,
        AnalyticsCall::Refresh { kind: MeasuredRecordKind::Alert, record_ids, .. }
        if record_ids.contains(&alert_id)
    )));
    sink.clear();

    let alert_tl_id = id_of(
        &service
            .create_with(
                tbl("AlertStateTimeline")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "alertId": alert_id,
                        "alertStateId": s.alert_ack,
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    assert!(sink.snapshot().iter().any(|c| matches!(
        c,
        AnalyticsCall::Refresh { kind: MeasuredRecordKind::Alert, record_ids, .. }
        if record_ids.contains(&alert_id)
    )));
    sink.clear();

    service
        .delete_by(
            tbl("AlertStateTimeline")?,
            DeleteBy::by_id(alert_tl_id, root.clone()),
        )
        .await?;
    assert!(sink.snapshot().iter().any(|c| matches!(
        c,
        AnalyticsCall::Refresh { kind: MeasuredRecordKind::Alert, record_ids, .. }
        if record_ids.contains(&alert_id)
    )));
    sink.clear();

    service
        .delete_by(tbl("Alert")?, DeleteBy::by_id(alert_id, root.clone()))
        .await?;
    assert!(sink.snapshot().iter().any(|c| matches!(
        c,
        AnalyticsCall::Tombstone { kind: MeasuredRecordKind::Alert, record_ids, .. }
        if record_ids.contains(&alert_id)
    )));
    sink.clear();

    // 3. ScheduledMaintenance anchor update, ScheduledMaintenanceStateTimeline create/delete,
    // ScheduledMaintenance delete tombstone.
    let starts = Utc::now() + Duration::hours(2);
    let sm_id = id_of(
        &service
            .create_with(
                tbl("ScheduledMaintenance")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "Analytics Maint",
                        "description": "Maint",
                        "startsAt": starts.to_rfc3339(),
                        "endsAt": (starts + Duration::hours(1)).to_rfc3339(),
                        "currentScheduledMaintenanceStateId": s.maint_scheduled,
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    sink.clear();

    service
        .update_by(
            tbl("ScheduledMaintenance")?,
            UpdateBy::by_id(
                sm_id,
                obj(json!({ "startsAt": (starts + Duration::minutes(15)).to_rfc3339() })),
                root.clone(),
            ),
        )
        .await?;
    assert!(sink.snapshot().iter().any(|c| matches!(
        c,
        AnalyticsCall::Refresh { kind: MeasuredRecordKind::ScheduledMaintenance, record_ids, .. }
        if record_ids.contains(&sm_id)
    )));
    sink.clear();

    let sm_tl = id_of(
        &service
            .create_with(
                tbl("ScheduledMaintenanceStateTimeline")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "scheduledMaintenanceId": sm_id,
                        "scheduledMaintenanceStateId": s.maint_ongoing,
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    assert!(sink.snapshot().iter().any(|c| matches!(
        c,
        AnalyticsCall::Refresh { kind: MeasuredRecordKind::ScheduledMaintenance, record_ids, .. }
        if record_ids.contains(&sm_id)
    )));
    sink.clear();

    service
        .delete_by(
            tbl("ScheduledMaintenanceStateTimeline")?,
            DeleteBy::by_id(sm_tl, root.clone()),
        )
        .await?;
    assert!(sink.snapshot().iter().any(|c| matches!(
        c,
        AnalyticsCall::Refresh { kind: MeasuredRecordKind::ScheduledMaintenance, record_ids, .. }
        if record_ids.contains(&sm_id)
    )));
    sink.clear();

    service
        .delete_by(tbl("ScheduledMaintenance")?, DeleteBy::by_id(sm_id, root))
        .await?;
    assert!(sink.snapshot().iter().any(|c| matches!(
        c,
        AnalyticsCall::Tombstone { kind: MeasuredRecordKind::ScheduledMaintenance, record_ids, .. }
        if record_ids.contains(&sm_id)
    )));
    Ok(())
}

// ============================================================================
// A4-T2-05: Incident severity/label change evaluates IncidentOnCallRules,
// releases active AI holds, and avoids needless reminder resets
// ============================================================================

#[tokio::test]
async fn a4_t2_05_incident_change_on_call_rules_ai_holds_and_reminder_gate_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_core(&pool).await?;
    let service = build_service(&pool, None, None)?;
    let root = InteractionProps::root();

    let pol_existing = insert_policy(&pool, s.project, "Existing Pol").await?;
    let pol_sev1_resp = insert_policy(&pool, s.project, "Sev1 Responder").await?;
    let pol_sev1_obs = insert_policy(&pool, s.project, "Sev1 Observer").await?;

    // Reminder rule matching all severities so incident gets a reminder schedule.
    sqlx::query(
        r#"INSERT INTO "IncidentReminderRule" ("_id", version, "projectId", name, "order", "isEnabled", "reminderIntervalInMinutes", "stopRemindersOnState")
           VALUES ($1, 1, $2, 'Every 15m', 1, TRUE, 15, 'Resolved')"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project)
    .execute(&pool)
    .await?;

    // IncidentOnCallRules matching Sev 1: one Responders rule (with After OneUptime AI) and one Observers rule.
    for (name, page_as, when, pol) in [
        (
            "Sev1 Resp Rule",
            "Responders",
            "After OneUptime AI",
            pol_sev1_resp,
        ),
        ("Sev1 Obs Rule", "Observers", "Right Away", pol_sev1_obs),
    ] {
        let r_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentOnCallRule" ("_id", version, "projectId", name, "isEnabled", "whenToPage", "pageAs")
               VALUES ($1, 1, $2, $3, TRUE, $4, $5)"#,
        )
        .bind(r_id)
        .bind(s.project)
        .bind(name)
        .bind(when)
        .bind(page_as)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentOnCallRuleIncidentSeverity" ("incidentOnCallRuleId", "incidentSeverityId") VALUES ($1, $2)"#,
        )
        .bind(r_id)
        .bind(s.inc_sev1)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentOnCallRuleOnCallDutyPolicy" ("incidentOnCallRuleId", "onCallDutyPolicyId") VALUES ($1, $2)"#,
        )
        .bind(r_id)
        .bind(pol)
        .execute(&pool)
        .await?;
    }

    // Create Incident at Sev 3 with Existing Pol.
    let inc_id = id_of(
        &service
            .create_with(
                tbl("Incident")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "Minor slowdown",
                        "incidentSeverityId": s.inc_sev3,
                        "onCallDutyPolicies": [pol_existing.to_string()],
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;

    // Pin nextReminderNotificationAt to a recognizable sentinel timestamp to detect needless resets.
    let sentinel = Utc::now() + Duration::minutes(42);
    sqlx::query(r#"UPDATE "Incident" SET "nextReminderNotificationAt" = $1 WHERE "_id" = $2"#)
        .bind(sentinel)
        .bind(inc_id)
        .execute(&pool)
        .await?;

    // Seed an active AI-held execution log on pol_existing.
    let ai_hold_log = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
             ("_id", version, "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
              status, "statusMessage", "userNotificationEventType",
              "pagingStartsAt", "aiHoldOutcome", "onCallPolicyExecutionRepeatCount")
           VALUES ($1, 1, $2, $3, $4, 'Waiting', 'Waiting for OneUptime AI.', 'IncidentCreated',
                   NOW() + INTERVAL '30 minutes', 'Holding', 1)"#,
    )
    .bind(ai_hold_log)
    .bind(s.project)
    .bind(pol_existing)
    .bind(inc_id)
    .execute(&pool)
    .await?;

    // 1. Unrelated title edit -> must NOT reset reminder, must NOT release AI hold, must NOT attach Sev1 rules.
    service
        .update_by(
            tbl("Incident")?,
            UpdateBy::by_id(
                inc_id,
                obj(json!({ "title": "Minor slowdown (updated)" })),
                root.clone(),
            ),
        )
        .await?;
    let after_title: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "nextReminderNotificationAt" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(inc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        after_title.map(|d| d.timestamp()),
        Some(sentinel.timestamp()),
        "unrelated title edit must NOT reset nextReminderNotificationAt"
    );

    // 2. No-op same-severity write -> also must NOT reset reminder.
    service
        .update_by(
            tbl("Incident")?,
            UpdateBy::by_id(
                inc_id,
                obj(json!({ "incidentSeverityId": s.inc_sev3 })),
                root.clone(),
            ),
        )
        .await?;
    let after_noop_sev: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "nextReminderNotificationAt" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(inc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        after_noop_sev.map(|d| d.timestamp()),
        Some(sentinel.timestamp()),
        "no-op same-severity edit must NOT reset nextReminderNotificationAt"
    );

    // 3. Raising severity to Sev 1 (highest severity!):
    //    - evaluates IncidentOnCallRules: attaches pol_sev1_resp, schedules pol_sev1_resp & pol_sev1_obs (observer unattached);
    //    - releases AI hold via release_ai_holds_now;
    //    - refreshes nextReminderNotificationAt!
    service
        .update_by(
            tbl("Incident")?,
            UpdateBy::by_id(
                inc_id,
                obj(json!({ "incidentSeverityId": s.inc_sev1 })),
                root,
            ),
        )
        .await?;

    let attached: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "onCallDutyPolicyId" FROM "IncidentOnCallDutyPolicy" WHERE "incidentId" = $1"#,
    )
    .bind(inc_id)
    .fetch_all(&pool)
    .await?;
    assert!(attached.contains(&pol_existing));
    assert!(
        attached.contains(&pol_sev1_resp),
        "matching responder policy must be attached"
    );
    assert!(
        !attached.contains(&pol_sev1_obs),
        "observer policy must NOT be attached to incident"
    );

    let new_runs: Vec<(Uuid, bool, String)> = sqlx::query_as(
        r#"SELECT "onCallDutyPolicyId", COALESCE("isObserverPage", FALSE), status
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByIncidentId" = $1 AND "_id" <> $2"#,
    )
    .bind(inc_id)
    .bind(ai_hold_log)
    .fetch_all(&pool)
    .await?;
    assert!(
        new_runs.iter().any(|(p, obs, st)| *p == pol_sev1_resp && !obs && st == "Scheduled"),
        "newly matching After OneUptime AI responder rule must page right away on change: {new_runs:?}"
    );
    assert!(
        new_runs
            .iter()
            .any(|(p, obs, st)| *p == pol_sev1_obs && *obs && st == "Scheduled"),
        "newly matching observer rule must schedule observer run: {new_runs:?}"
    );

    let (hold_status, hold_outcome): (String, Option<String>) = sqlx::query_as(
        r#"SELECT status, "aiHoldOutcome" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(ai_hold_log)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        hold_status, "Scheduled",
        "AI-held run must be released on Sev 1 raise"
    );
    assert_eq!(hold_outcome.as_deref(), Some("Handed off"));

    let after_sev1: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "nextReminderNotificationAt" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(inc_id)
    .fetch_one(&pool)
    .await?;
    assert_ne!(
        after_sev1.map(|d| d.timestamp()),
        Some(sentinel.timestamp()),
        "real severity change must refresh nextReminderNotificationAt"
    );
    Ok(())
}

// ============================================================================
// A4-T2-08: EscalationRule delete cleans up child targets/time-logs, records
// run place, invalidates OnDutyPoliciesCache; EscalationRuleTarget scopes
// time-logs, honors pageNextInRotation, refreshes schedule roster/version
// ============================================================================

#[tokio::test]
async fn a4_t2_08_escalation_rule_delete_time_logs_and_schedule_roster_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_core(&pool).await?;
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let service = build_service(
        &pool,
        Some(Arc::clone(&cache) as Arc<dyn CacheBackend>),
        None,
    )?;
    let root = InteractionProps::root();
    let non_root = owner_props(s.user_a, s.project);

    let pol_id = insert_policy(&pool, s.project, "EscDel Policy").await?;

    // Two escalation rules: rule1 (to be deleted) and rule2 (unrelated, must stay untouched).
    let rule1 = id_of(
        &service
            .create_with(
                tbl("OnCallDutyPolicyEscalationRule")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "onCallDutyPolicyId": pol_id,
                        "name": "Level 1",
                        "order": 1,
                        "escalateAfterInMinutes": 10,
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let rule2 = id_of(
        &service
            .create_with(
                tbl("OnCallDutyPolicyEscalationRule")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "onCallDutyPolicyId": pol_id,
                        "name": "Level 2",
                        "order": 2,
                        "escalateAfterInMinutes": 10,
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;

    // Two schedules with currentUserIdOnRoster = user_a (plus an active layer so roster refresh keeps user_a).
    let (sched_primary, sched_backup) = (Uuid::new_v4(), Uuid::new_v4());
    for (sid, name) in [(sched_primary, "SchedA"), (sched_backup, "SchedB")] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", version, "projectId", name, slug, "currentUserIdOnRoster", "shiftConfigVersion")
               VALUES ($1, 1, $2, $3, $4, $5, 1)"#,
        )
        .bind(sid)
        .bind(s.project)
        .bind(name)
        .bind(format!("sch-{}", sid.simple()))
        .bind(s.user_a)
        .execute(&pool)
        .await?;
        let layer_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", version, "projectId", "onCallDutyPolicyScheduleId", name, "order", "startsAt", "handOffTime")
               VALUES ($1, 1, $2, $3, 'L1', 1, NOW() - INTERVAL '1 day', NOW() - INTERVAL '1 day')"#,
        )
        .bind(layer_id)
        .bind(s.project)
        .bind(sid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", version, "projectId", "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId", "userId", "order")
               VALUES ($1, 1, $2, $3, $4, $5, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(s.project)
        .bind(sid)
        .bind(layer_id)
        .bind(s.user_a)
        .execute(&pool)
        .await?;
    }

    // Attach User, Team, Schedule(primary), Schedule(pageNextInRotation=true) to rule1; User to rule2.
    service
        .create_with(
            tbl("OnCallDutyPolicyEscalationRuleUser")?,
            CreateBy::new(
                obj(json!({
                    "projectId": s.project,
                    "onCallDutyPolicyId": pol_id,
                    "onCallDutyPolicyEscalationRuleId": rule1,
                    "userId": s.user_a,
                })),
                root.clone(),
            ),
        )
        .await?;
    service
        .create_with(
            tbl("OnCallDutyPolicyEscalationRuleTeam")?,
            CreateBy::new(
                obj(json!({
                    "projectId": s.project,
                    "onCallDutyPolicyId": pol_id,
                    "onCallDutyPolicyEscalationRuleId": rule1,
                    "teamId": s.team,
                })),
                root.clone(),
            ),
        )
        .await?;
    service
        .create_with(
            tbl("OnCallDutyPolicyEscalationRuleSchedule")?,
            CreateBy::new(
                obj(json!({
                    "projectId": s.project,
                    "onCallDutyPolicyId": pol_id,
                    "onCallDutyPolicyEscalationRuleId": rule1,
                    "onCallDutyPolicyScheduleId": sched_primary,
                    "pageNextInRotation": false,
                })),
                root.clone(),
            ),
        )
        .await?;
    service
        .create_with(
            tbl("OnCallDutyPolicyEscalationRuleSchedule")?,
            CreateBy::new(
                obj(json!({
                    "projectId": s.project,
                    "onCallDutyPolicyId": pol_id,
                    "onCallDutyPolicyEscalationRuleId": rule1,
                    "onCallDutyPolicyScheduleId": sched_backup,
                    "pageNextInRotation": true,
                })),
                root.clone(),
            ),
        )
        .await?;
    service
        .create_with(
            tbl("OnCallDutyPolicyEscalationRuleUser")?,
            CreateBy::new(
                obj(json!({
                    "projectId": s.project,
                    "onCallDutyPolicyId": pol_id,
                    "onCallDutyPolicyEscalationRuleId": rule2,
                    "userId": s.user_a,
                })),
                root.clone(),
            ),
        )
        .await?;

    // Verify shiftConfigVersion bumped on Schedule target attach.
    let ver_after_attach: i32 = sqlx::query_scalar(
        r#"SELECT "shiftConfigVersion" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(sched_primary)
    .fetch_one(&pool)
    .await?;
    assert!(
        ver_after_attach >= 2,
        "attaching schedule must bump shiftConfigVersion"
    );

    // Verify scoped time logs: direct User (1), Team (2 members), primary Schedule (1),
    // backup pageNextInRotation=true Schedule (0!), plus rule2 direct User (1).
    let rule1_direct: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyTimeLog"
           WHERE "onCallDutyPolicyEscalationRuleId" = $1 AND "teamId" IS NULL AND "onCallDutyPolicyScheduleId" IS NULL AND "endsAt" IS NULL"#,
    )
    .bind(rule1)
    .fetch_one(&pool)
    .await?;
    let rule1_team: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyTimeLog"
           WHERE "onCallDutyPolicyEscalationRuleId" = $1 AND "teamId" = $2 AND "endsAt" IS NULL"#,
    )
    .bind(rule1)
    .bind(s.team)
    .fetch_one(&pool)
    .await?;
    let rule1_sched_primary: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyTimeLog"
           WHERE "onCallDutyPolicyEscalationRuleId" = $1 AND "onCallDutyPolicyScheduleId" = $2 AND "endsAt" IS NULL"#,
    )
    .bind(rule1)
    .bind(sched_primary)
    .fetch_one(&pool)
    .await?;
    let rule1_sched_backup: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyTimeLog"
           WHERE "onCallDutyPolicyEscalationRuleId" = $1 AND "onCallDutyPolicyScheduleId" = $2"#,
    )
    .bind(rule1)
    .bind(sched_backup)
    .fetch_one(&pool)
    .await?;
    assert_eq!(rule1_direct, 1);
    assert_eq!(rule1_team, 2);
    assert_eq!(rule1_sched_primary, 1);
    assert_eq!(
        rule1_sched_backup, 0,
        "pageNextInRotation=true must NOT open a time log"
    );

    // Active execution log currently on rule1.
    let active_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
             ("_id", version, "projectId", "onCallDutyPolicyId",
              "lastExecutedEscalationRuleId", "lastExecutedEscalationRuleOrder",
              status, "statusMessage", "userNotificationEventType", "onCallPolicyExecutionRepeatCount")
           VALUES ($1, 1, $2, $3, $4, NULL, 'Executing', 'Paging L1', 'IncidentCreated', 1)"#,
    )
    .bind(active_run)
    .bind(s.project)
    .bind(pol_id)
    .bind(rule1)
    .execute(&pool)
    .await?;

    // Non-root delete WITHOUT _id must be refused.
    let no_id_err = service
        .delete_by(
            tbl("OnCallDutyPolicyEscalationRule")?,
            DeleteBy::new(
                obj(json!({ "onCallDutyPolicyId": pol_id })),
                non_root.clone(),
            ),
        )
        .await
        .err();
    assert!(
        matches!(no_id_err, Some(DbError::BadData(_))),
        "non-root delete without _id must fail with BadData, got: {no_id_err:?}"
    );

    let cache_key = format!(
        "{ON_DUTY_POLICIES_CACHE_NAMESPACE}-{}",
        s.project.to_string().to_ascii_lowercase()
    );
    let gen_before = cache.get(&cache_key).await?;

    // Non-root delete by _id succeeds and performs full cleanup!
    service
        .delete_by(
            tbl("OnCallDutyPolicyEscalationRule")?,
            DeleteBy::by_id(rule1, non_root),
        )
        .await?;

    // 1. Active run recorded its place (`lastExecutedEscalationRuleOrder = 1`).
    let recorded_order: Option<i32> = sqlx::query_scalar(
        r#"SELECT "lastExecutedEscalationRuleOrder" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(active_run)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        recorded_order,
        Some(1),
        "active run must record deleted rule order"
    );

    // 2. Child rows soft-deleted.
    for child in [
        "OnCallDutyPolicyEscalationRuleUser",
        "OnCallDutyPolicyEscalationRuleTeam",
        "OnCallDutyPolicyEscalationRuleSchedule",
    ] {
        let remaining: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "{child}" WHERE "onCallDutyPolicyEscalationRuleId" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(rule1)
        .fetch_one(&pool)
        .await?;
        assert_eq!(remaining, 0, "all child {child} rows must be soft-deleted");
    }

    // 3. All rule1 time logs closed; rule2's time log stays OPEN!
    let rule1_open_after: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyTimeLog"
           WHERE "onCallDutyPolicyEscalationRuleId" = $1 AND "endsAt" IS NULL"#,
    )
    .bind(rule1)
    .fetch_one(&pool)
    .await?;
    let rule2_open_after: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyTimeLog"
           WHERE "onCallDutyPolicyEscalationRuleId" = $1 AND "endsAt" IS NULL"#,
    )
    .bind(rule2)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        rule1_open_after, 0,
        "all rule1 time logs must be closed on delete"
    );
    assert_eq!(
        rule2_open_after, 1,
        "unrelated rule2 time log must remain open"
    );

    // 4. OnDutyPoliciesCache invalidated & schedule shiftConfigVersion bumped again on detach!
    let gen_after = cache.get(&cache_key).await?;
    assert_ne!(
        gen_after, gen_before,
        "OnDutyPoliciesCache must be bumped on escalation rule delete"
    );
    let ver_after_detach: i32 = sqlx::query_scalar(
        r#"SELECT "shiftConfigVersion" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(sched_primary)
    .fetch_one(&pool)
    .await?;
    assert!(
        ver_after_detach > ver_after_attach,
        "detaching schedule via rule delete must bump shiftConfigVersion"
    );
    Ok(())
}

// ============================================================================
// A4-T2-09: Pinned pre-write queries & empty updated_ids/deleted_ids guards
// ============================================================================

#[tokio::test]
async fn a4_t2_09_pinned_pre_write_queries_and_empty_ids_guards_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_core(&pool).await?;
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let service = build_service(
        &pool,
        Some(Arc::clone(&cache) as Arc<dyn CacheBackend>),
        None,
    )?;
    let non_root = owner_props(s.user_a, s.project);

    let ghost_id = Uuid::new_v4();
    let jobs_before: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_jobs""#)
        .fetch_one(&pool)
        .await?;

    // Updates/deletes matching zero rows across Schedule, HolidayCalendar, Holiday,
    // ScheduledMaintenance, and EscalationRuleUser must cleanly no-op without side effects.
    let r1 = service
        .update_by(
            tbl("OnCallDutyPolicySchedule")?,
            UpdateBy::by_id(ghost_id, obj(json!({ "name": "Ghost" })), non_root.clone()),
        )
        .await?;
    assert_eq!(r1, 0);

    let r2 = service
        .update_by(
            tbl("HolidayCalendar")?,
            UpdateBy::by_id(
                ghost_id,
                obj(json!({ "calendarUrl": "https://example.org/none.ics" })),
                non_root.clone(),
            ),
        )
        .await?;
    assert_eq!(r2, 0);

    let r3 = service
        .update_by(
            tbl("Holiday")?,
            UpdateBy::by_id(
                ghost_id,
                obj(json!({ "name": "No Holiday" })),
                non_root.clone(),
            ),
        )
        .await?;
    assert_eq!(r3, 0);

    let r4 = service
        .delete_by(tbl("Holiday")?, DeleteBy::by_id(ghost_id, non_root.clone()))
        .await?;
    assert_eq!(r4, 0);

    let r5 = service
        .update_by(
            tbl("ScheduledMaintenance")?,
            UpdateBy::by_id(
                ghost_id,
                obj(json!({ "startsAt": (Utc::now() + Duration::hours(1)).to_rfc3339() })),
                non_root.clone(),
            ),
        )
        .await?;
    assert_eq!(r5, 0);

    let r6 = service
        .delete_by(
            tbl("OnCallDutyPolicyEscalationRuleUser")?,
            DeleteBy::by_id(ghost_id, non_root),
        )
        .await?;
    assert_eq!(r6, 0);

    let jobs_after: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_jobs""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        jobs_after, jobs_before,
        "empty updates/deletes must enqueue zero jobs"
    );
    Ok(())
}

// ============================================================================
// A4-T2-10: Ongoing ScheduledMaintenance locks changeMonitorStatusToId, diffs
// held monitors & networkSites (ancestor rollups), invalidates suppression cache
// ============================================================================

#[tokio::test]
async fn a4_t2_10_maintenance_monitor_lock_network_sites_and_suppression_cache_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_core(&pool).await?;
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let service = build_service(
        &pool,
        Some(Arc::clone(&cache) as Arc<dyn CacheBackend>),
        None,
    )?;
    let root = InteractionProps::root();
    let non_root = owner_props(s.user_a, s.project);

    let mon_held = insert_monitor(&pool, s.project, "HeldMon", s.mon_op).await?;
    let mon_unheld = insert_monitor(&pool, s.project, "UnheldMon", s.mon_op).await?;

    // Parent & child NetworkSites with nextRollupDueAt far in the future.
    let site_parent = Uuid::new_v4();
    let site_child = Uuid::new_v4();
    let far_future = Utc::now() + Duration::days(30);
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", version, "projectId", name, slug, "nextRollupDueAt")
           VALUES ($1, 1, $2, 'HQ', 'hq', $3)"#,
    )
    .bind(site_parent)
    .bind(s.project)
    .bind(far_future)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", version, "projectId", name, slug, "parentSiteId", "nextRollupDueAt")
           VALUES ($1, 1, $2, 'Floor 1', 'floor-1', $3, $4)"#,
    )
    .bind(site_child)
    .bind(s.project)
    .bind(site_parent)
    .bind(far_future)
    .execute(&pool)
    .await?;

    let sup_key = format!(
        "{MAINTENANCE_SUPPRESSION_NAMESPACE}-{}",
        s.project.to_string().to_ascii_lowercase()
    );
    assert!(cache.get(&sup_key).await?.is_none());

    // Create ScheduledMaintenance in Scheduled state -> bumps suppression cache.
    let starts = Utc::now() - Duration::minutes(5);
    let ends = Utc::now() + Duration::hours(2);
    let sm_id = id_of(
        &service
            .create_with(
                tbl("ScheduledMaintenance")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "Switch Upgrade",
                        "description": "Core switches",
                        "startsAt": starts.to_rfc3339(),
                        "endsAt": ends.to_rfc3339(),
                        "currentScheduledMaintenanceStateId": s.maint_scheduled,
                        "changeMonitorStatusToId": s.mon_maint,
                        "monitors": [mon_held.to_string(), mon_unheld.to_string()],
                    })),
                    non_root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let gen_after_create = cache.get(&sup_key).await?;
    assert!(
        gen_after_create.is_some(),
        "ScheduledMaintenance create must bump suppression cache"
    );

    // Transition to Ongoing via ScheduledMaintenanceStateTimeline -> holds monitors & bumps cache!
    let tl_ongoing = id_of(
        &service
            .create_with(
                tbl("ScheduledMaintenanceStateTimeline")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "scheduledMaintenanceId": sm_id,
                        "scheduledMaintenanceStateId": s.maint_ongoing,
                    })),
                    root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let gen_after_ongoing = cache.get(&sup_key).await?;
    assert_ne!(
        gen_after_ongoing, gen_after_create,
        "StateTimeline create must bump suppression cache"
    );

    // Mark mon_unheld as NOT disabled by maintenance so we prove detach leaves it alone.
    sqlx::query(
        r#"UPDATE "Monitor" SET "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = FALSE
           WHERE "_id" = $1"#,
    )
    .bind(mon_unheld)
    .execute(&pool)
    .await?;
    let mon_held_flag: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", FALSE)
           FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(mon_held)
    .fetch_one(&pool)
    .await?;
    assert!(
        mon_held_flag,
        "ongoing event must mark attached monitor disabled"
    );

    // 1. Changing changeMonitorStatusToId to a DIFFERENT status after start MUST be refused!
    let lock_err = service
        .update_by(
            tbl("ScheduledMaintenance")?,
            UpdateBy::by_id(
                sm_id,
                obj(json!({ "changeMonitorStatusToId": s.mon_down })),
                non_root.clone(),
            ),
        )
        .await
        .err();
    match lock_err {
        Some(DbError::BadData(msg)) => assert_eq!(msg, MONITOR_STATUS_LOCKED_AFTER_START_MESSAGE),
        other => return Err(format!("expected locked BadData, got {other:?}").into()),
    }

    // Sending the SAME changeMonitorStatusToId succeeds.
    service
        .update_by(
            tbl("ScheduledMaintenance")?,
            UpdateBy::by_id(
                sm_id,
                obj(json!({ "changeMonitorStatusToId": s.mon_maint })),
                non_root.clone(),
            ),
        )
        .await?;

    // 2. Detaching mon_held + attaching site_child on ongoing event releases mon_held,
    // marks BOTH site_child and ancestor site_parent due for rollup, enqueues rollup job, and bumps cache!
    service
        .update_by(
            tbl("ScheduledMaintenance")?,
            UpdateBy::by_id(
                sm_id,
                obj(json!({
                    "monitors": [],
                    "networkSites": [site_child.to_string()],
                })),
                non_root.clone(),
            ),
        )
        .await?;

    let mon_held_after: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", FALSE)
           FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(mon_held)
    .fetch_one(&pool)
    .await?;
    assert!(
        !mon_held_after,
        "detaching held monitor from ongoing event must release it"
    );

    for (label, sid) in [("child", site_child), ("parent", site_parent)] {
        let due: DateTime<Utc> =
            sqlx::query_scalar(r#"SELECT "nextRollupDueAt" FROM "NetworkSite" WHERE "_id" = $1"#)
                .bind(sid)
                .fetch_one(&pool)
                .await?;
        assert!(
            due <= Utc::now() + Duration::seconds(5),
            "{label} NetworkSite nextRollupDueAt must be marked due now, got {due}"
        );
    }
    let rollup_jobs: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs" WHERE payload->>'jobName' = 'NetworkSite:RecomputeDueRollups'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert!(
        rollup_jobs >= 1,
        "expected NetworkSite:RecomputeDueRollups job enqueued"
    );

    let gen_after_update = cache.get(&sup_key).await?;
    assert_ne!(
        gen_after_update, gen_after_ongoing,
        "ScheduledMaintenance update must bump suppression cache"
    );

    // 3. Deleting StateTimeline and ScheduledMaintenance each bump suppression cache!
    service
        .delete_by(
            tbl("ScheduledMaintenanceStateTimeline")?,
            DeleteBy::by_id(tl_ongoing, root),
        )
        .await?;
    let gen_after_tl_del = cache.get(&sup_key).await?;
    assert_ne!(
        gen_after_tl_del, gen_after_update,
        "StateTimeline delete must bump suppression cache"
    );

    service
        .delete_by(
            tbl("ScheduledMaintenance")?,
            DeleteBy::by_id(sm_id, non_root),
        )
        .await?;
    let gen_after_sm_del = cache.get(&sup_key).await?;
    assert_ne!(
        gen_after_sm_del, gen_after_tl_del,
        "ScheduledMaintenance delete must bump suppression cache"
    );
    Ok(())
}

// ============================================================================
// A4-T5-11: LiveNotificationDispatcher loads full CustomChannelConfig (HTTP +
// MQTT), dispatches canonical v1 payload via send_custom_channel, records
// deliveryHealth, and writes ZERO rows to project "WebhookLog"
// ============================================================================

type CapturedDelivery = (HashMap<String, String>, Value);

#[derive(Clone, Default)]
struct CapturedWebhook {
    received: Arc<Mutex<Vec<CapturedDelivery>>>,
}

async fn capture_handler(
    State(state): State<CapturedWebhook>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> StatusCode {
    let hdrs = headers
        .iter()
        .filter_map(|(k, v)| {
            v.to_str()
                .ok()
                .map(|s| (k.as_str().to_ascii_lowercase(), s.to_string()))
        })
        .collect();
    state.received.lock().push((hdrs, body));
    StatusCode::OK
}

#[tokio::test]
async fn a4_t5_11_custom_channel_http_and_mqtt_v1_payload_no_webhook_log_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_core(&pool).await?;

    // Start local HTTP receiver for the HTTP custom channel.
    let captured = CapturedWebhook::default();
    let app = Router::new()
        .route("/hook", post(capture_handler))
        .with_state(captured.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let broker = Broker::letting_in("siren", "mqtt-pass").await?;

    let hook_url = format!("http://127.0.0.1:{}/hook", addr.port());
    let enc_hook_url = ou_crypto::encrypt(&hook_url, SECRET);
    let enc_http_secret = ou_crypto::encrypt("http-chan-hmac-secret", SECRET);
    let enc_mqtt_broker = ou_crypto::encrypt(&format!("mqtt://{}", broker.address), SECRET);
    let enc_mqtt_pass = ou_crypto::encrypt("mqtt-pass", SECRET);

    let http_ch_id = Uuid::new_v4();
    let mqtt_ch_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel"
             ("_id", version, name, transport, "webhookUrl", secret, "isEnabled", "pageEveryoneByDefault", "mqttRetain")
           VALUES ($1, 1, 'HTTP Pager', 'http', $2, $3, TRUE, TRUE, FALSE)"#,
    )
    .bind(http_ch_id)
    .bind(&enc_hook_url)
    .bind(&enc_http_secret)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel"
             ("_id", version, name, transport, secret, "mqttBrokerUrl", "mqttTopicTemplate", "mqttQos", "mqttRetain", "mqttUsername", "mqttPassword", "isEnabled", "pageEveryoneByDefault")
           VALUES ($1, 1, 'MQTT Siren', 'mqtt', $2, $3, 'oneuptime/{{event}}', 1, TRUE, 'siren', $4, TRUE, TRUE)"#,
    )
    .bind(mqtt_ch_id)
    .bind(&enc_http_secret)
    .bind(&enc_mqtt_broker)
    .bind(&enc_mqtt_pass)
    .execute(&pool)
    .await?;

    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, description, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "declaredAt")
           VALUES ($1, 1, $2, 'Primary DB Outage', 'primary-db-outage', 'Primary unreachable', $3, $4, 7, 'INC-7', NOW())"#,
    )
    .bind(inc_id)
    .bind(s.project)
    .bind(s.inc_created)
    .bind(s.inc_sev1)
    .execute(&pool)
    .await?;

    let pg_for_mail = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let reading = ServerEmailEnvironmentReading {
        is_set: true,
        server_type: Some(EmailServerType::Sendgrid),
        settings: Some(ServerEmailSettings {
            email_server_type: Some("Sendgrid".to_string()),
            sendgrid_api_key: Some("SG.test".to_string()),
            sendgrid_from_email: Some("alerts@app.test".to_string()),
            sendgrid_from_name: Some("OneUptime".to_string()),
            ..ServerEmailSettings::default()
        }),
        problems: Vec::new(),
        ignored: Vec::new(),
    };
    let mail_service = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(pg_for_mail)),
        Arc::new(NoopMailTransports),
        reading,
        EmailRenderSettings::default(),
        "https://app.test/admin".to_string(),
    ));
    let ssrf = SsrfPolicy {
        allow_private_networks: true,
        allowed_protocols: vec!["http".to_string(), "https".to_string()],
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
        ..SsrfPolicy::default()
    };

    let dispatcher = LiveNotificationDispatcher::new(
        pool.clone(),
        Some(mail_service),
        Arc::new(InMemoryTwilioAccounts::default()),
        SECRET,
        None,
    )
    .with_public_base_url("https://app.test")
    .with_signing_key(SECRET)
    .with_webhook_ssrf_policy(ssrf)
    .with_enterprise_features(Arc::new(ActiveCustomChannelFeatures));

    let pol_id = insert_policy(&pool, s.project, "On-Call Primary").await?;
    let esc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", version, "projectId", "onCallDutyPolicyId", name, "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'L1', 1, 10)"#,
    )
    .bind(esc_id)
    .bind(s.project)
    .bind(pol_id)
    .execute(&pool)
    .await?;
    let exec_log_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
             ("_id", version, "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
              "lastExecutedEscalationRuleId",
              status, "statusMessage", "userNotificationEventType", "onCallPolicyExecutionRepeatCount")
           VALUES ($1, 1, $2, $3, $4, $5, 'Executing', 'Paging', 'IncidentCreated', 1)"#,
    )
    .bind(exec_log_id)
    .bind(s.project)
    .bind(pol_id)
    .bind(inc_id)
    .bind(esc_id)
    .execute(&pool)
    .await?;

    let exec_tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
             ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
              "onCallDutyPolicyExecutionLogId", "triggeredByIncidentId", "alertSentToUserId",
              "userNotificationEventType", status, "statusMessage")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Incident Created', 'Executing', 'Paging')"#,
    )
    .bind(exec_tl_id)
    .bind(s.project)
    .bind(pol_id)
    .bind(esc_id)
    .bind(exec_log_id)
    .bind(inc_id)
    .bind(s.user_a)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog"
             ("_id", version, "projectId", "userId", "triggeredByIncidentId",
              "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
              "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
              status, "statusMessage", "userNotificationEventType")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Scheduled', 'Scheduled', 'Incident Created')"#,
    )
    .bind(Uuid::new_v4())
    .bind(s.project)
    .bind(s.user_a)
    .bind(inc_id)
    .bind(pol_id)
    .bind(esc_id)
    .bind(exec_log_id)
    .bind(exec_tl_id)
    .execute(&pool)
    .await?;

    let _ = dispatcher
        .dispatch_page(
            &s.project.to_string(),
            &exec_log_id.to_string(),
            &s.user_a.to_string(),
            "Primary DB Outage",
        )
        .await?;
    on_their_way::finish().await;

    server.abort();

    // 1. HTTP custom channel received canonical v1 payload + signed custom-channel-action links!
    let deliveries = captured.received.lock().clone();
    assert_eq!(
        deliveries.len(),
        1,
        "HTTP custom channel must receive exactly 1 delivery"
    );
    let (hdrs, body) = &deliveries[0];
    assert!(
        hdrs.get("x-oneuptime-signature")
            .is_some_and(|v| v.starts_with("sha256=")),
        "expected HMAC signature header, got headers: {hdrs:?}"
    );
    assert_eq!(
        hdrs.get("x-oneuptime-event").map(String::as_str),
        Some("on-call.incident.created")
    );
    assert_eq!(body["version"], json!(1));
    assert_eq!(body["event"], json!("on-call.incident.created"));
    assert_eq!(body["channel"]["id"], json!(http_ch_id.to_string()));
    assert_eq!(body["channel"]["name"], json!("HTTP Pager"));
    assert_eq!(body["project"]["id"], json!(s.project.to_string()));
    assert_eq!(body["user"]["id"], json!(s.user_a.to_string()));
    assert_eq!(body["recordType"], json!("incident"));
    assert_eq!(body["record"]["id"], json!(inc_id.to_string()));
    assert_eq!(body["record"]["title"], json!("Primary DB Outage"));
    let ack_url = body["actions"]["acknowledge"]
        .as_str()
        .ok_or("missing actions.acknowledge URL")?;
    assert!(
        ack_url.contains("/api/custom-notification-channel/page/")
            && ack_url.contains("/acknowledge?token="),
        "unexpected action link: {ack_url}"
    );
    let token = ack_url
        .split("token=")
        .nth(1)
        .ok_or("missing token query param")?;
    let claims: Value = ou_crypto::verify_hs256_jwt(token, SECRET)
        .map_err(|e| format!("invalid action token: {e}"))?;
    assert_eq!(
        claims.get("purpose").and_then(Value::as_str),
        Some(CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE)
    );

    // 2. The MQTT channel's broker got the same page, with what the company's app checks it
    //    with (#17660).
    let pages = broker.published(1).await;
    let [page] = pages.as_slice() else {
        return Err(format!("one page was to come: {pages:?}").into());
    };
    assert_eq!(page.topic, "oneuptime/on-call.incident.created");
    assert_eq!((page.qos, page.is_retained), (1, true));
    assert!(page.is_signed_with("http-chan-hmac-secret"), "{page:?}");
    assert_eq!(
        page.user_property("X-OneUptime-Event"),
        Some("on-call.incident.created")
    );
    let paged: Value = serde_json::from_slice(&page.body)?;
    assert_eq!(paged["channel"]["name"], json!("MQTT Siren"));
    assert_eq!(paged["user"], body["user"]);
    assert_eq!(paged["record"], body["record"]);

    // deliveryHealth says of both that they work.
    for channel in [http_ch_id, mqtt_ch_id] {
        let health: Option<Value> = sqlx::query_scalar(
            r#"SELECT "deliveryHealth" FROM "CustomNotificationChannel" WHERE "_id" = $1"#,
        )
        .bind(channel)
        .fetch_one(&pool)
        .await?;
        let health = health.unwrap_or_default();
        assert!(health["lastSucceededAt"].is_string(), "{health}");
    }

    // 3. ZERO rows written into project "WebhookLog"!
    let webhook_logs: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "WebhookLog" WHERE "projectId" = $1"#)
            .bind(s.project)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        webhook_logs, 0,
        "installation CustomNotificationChannel sends must NOT write into project WebhookLog"
    );
    Ok(())
}

// ============================================================================
// A4-T2-18: Refuse direct incidentEpisodeId/alertEpisodeId writes on update &
// handle notifyAddedStatusPagesOfIncidentCreated on Incident statusPages update
// ============================================================================

#[tokio::test]
async fn a4_t2_18_refuse_episode_update_and_notify_added_status_pages_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let s = seed_core(&pool).await?;
    let service = build_service(&pool, None, None)?;
    let non_root = owner_props(s.user_a, s.project);
    let mut root_in_project = InteractionProps::root();
    root_in_project.tenant_id = Some(s.project.to_string());

    let inc_id = id_of(
        &service
            .create_with(
                tbl("Incident")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "Scope Inc",
                        "incidentSeverityId": s.inc_sev1,
                    })),
                    non_root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let alert_id = id_of(
        &service
            .create_with(
                tbl("Alert")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "Scope Alert",
                        "alertSeverityId": s.alert_sev1,
                    })),
                    non_root.clone(),
                ),
            )
            .await?
            .record,
    )?;

    // Seed real episodes in the same project so ProjectReferencesService passes and
    // RecordHooks::on_before_update's refuse_episode_written refuses direct writes.
    let inc_ep_id = id_of(
        &service
            .create_with(
                tbl("IncidentEpisode")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "Existing Inc Ep",
                        "incidentSeverityId": s.inc_sev1,
                    })),
                    non_root.clone(),
                ),
            )
            .await?
            .record,
    )?;
    let alert_ep_id = id_of(
        &service
            .create_with(
                tbl("AlertEpisode")?,
                CreateBy::new(
                    obj(json!({
                        "projectId": s.project,
                        "title": "Existing Alert Ep",
                        "alertSeverityId": s.alert_sev1,
                    })),
                    non_root.clone(),
                ),
            )
            .await?
            .record,
    )?;

    // 1. Direct episode ID updates from non-root OR root-in-project MUST be refused!
    for props in [non_root.clone(), root_in_project.clone()] {
        let inc_err = service
            .update_by(
                tbl("Incident")?,
                UpdateBy::by_id(
                    inc_id,
                    obj(json!({ "incidentEpisodeId": inc_ep_id })),
                    props.clone(),
                ),
            )
            .await
            .err();
        assert!(
            matches!(inc_err, Some(DbError::BadData(ref m)) if m.contains("incidentEpisodeId cannot be set directly")),
            "expected episode update refusal on Incident, got: {inc_err:?}"
        );

        let alert_err = service
            .update_by(
                tbl("Alert")?,
                UpdateBy::by_id(
                    alert_id,
                    obj(json!({ "alertEpisodeId": alert_ep_id })),
                    props,
                ),
            )
            .await
            .err();
        assert!(
            matches!(alert_err, Some(DbError::BadData(ref m)) if m.contains("alertEpisodeId cannot be set directly")),
            "expected episode update refusal on Alert, got: {alert_err:?}"
        );
    }

    // 2. Incident status-page scope update with notifyAddedStatusPagesOfIncidentCreated = true:
    let sp1 = insert_status_page(&pool, s.project, "Main Status").await?;
    let sp2 = insert_status_page(&pool, s.project, "EU Status").await?;

    // Start with sp1 attached and creation notification already Sent (with statusPagesNotifiedOnCreation NULL).
    sqlx::query(
        r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId") VALUES ($1, $2)"#,
    )
    .bind(inc_id)
    .bind(sp1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "Incident"
           SET "isScopedToStatusPages" = TRUE,
               "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated" = TRUE,
               "subscriberNotificationStatusOnIncidentCreated" = 'Sent',
               "statusPagesNotifiedOnCreation" = NULL
           WHERE "_id" = $1"#,
    )
    .bind(inc_id)
    .execute(&pool)
    .await?;

    // Non-root adds sp2 with miscDataProps.notifyAddedStatusPagesOfIncidentCreated = true!
    let mut upd = UpdateBy::by_id(
        inc_id,
        obj(json!({ "statusPages": [sp1.to_string(), sp2.to_string()] })),
        non_root,
    );
    upd.misc_data_props.insert(
        "notifyAddedStatusPagesOfIncidentCreated".to_string(),
        json!(true),
    );
    service.update_by(tbl("Incident")?, upd).await?;

    let (notif_status, notified_list): (String, Option<Value>) = sqlx::query_as(
        r#"SELECT "subscriberNotificationStatusOnIncidentCreated", "statusPagesNotifiedOnCreation"
           FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(inc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        notif_status, "Pending",
        "adding a status page with notifyAddedStatusPagesOfIncidentCreated must queue Pending"
    );
    let seeded_ids: Vec<String> = notified_list
        .as_ref()
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_ascii_lowercase))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        seeded_ids,
        vec![sp1.to_string().to_ascii_lowercase()],
        "statusPagesNotifiedOnCreation must be seeded with prior page sp1 so only sp2 gets notified"
    );

    // Scope-change feed entry written naming EU Status and the queued notification message!
    let feeds: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1"#,
    )
    .bind(inc_id)
    .fetch_all(&pool)
    .await?;
    assert!(
        feeds.iter().any(|md| md.contains("EU Status")
            && md.contains("Subscribers of the added status pages will be sent the notification that this incident was created.")),
        "expected scope-change feed entry mentioning EU Status and queued notice, got: {feeds:?}"
    );
    Ok(())
}
