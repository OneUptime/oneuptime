//! Live PostgreSQL integration tests for Wave 3A (`ou-domain-incidents`):
//! - All 9 newly implemented PG store methods (`affected_resources`, `who_was_told`,
//!   `ai_activity_logs`, `user_readiness`).
//! - `LiveNotificationDispatcher` (`dispatch_page`, `dispatch_setup_reminder`,
//!   `refresh_holiday_calendar` over a live local HTTP ICS endpoint + SSRF policy).
//! - `LiveAiDraftProvider` (`generate_draft`, `summarize_call_transcript`, `start_code_task`
//!   against live PostgreSQL; the "Generate with AI" routes, over a record's timeline and
//!   notes, are `ai_drafts_pg.rs`').
//! - `ServerProducts` enforcement via `GlobalConfig.serverProducts` toggling `"incidents"`,
//!   `"alerts"`, and `"on-call"` across real Axum HTTP routes.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::routing::get;
use axum::Router;
use chrono::{Duration, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{
    AiLogRequest, AiLogResponse, ProjectLlm, AI_INCIDENT_CALL_SUMMARY_FEATURE,
    INTERACTIVE_AI_GENERATION_TIMEOUT_MS,
};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
use ou_config::{EnvSource, DEFAULT_ENCRYPTION_SECRET};
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::escalation::{
    ExecutionLogRecord, ExecutionLogTimelineRecord, OnCallDutyPolicyStatus, TriggeredRecordKind,
    UserNotificationExecutionStatus, UserOnCallLogRecord,
};
use ou_domain_incidents::live_ai::{
    AI_INCIDENT_INTERNAL_NOTE_FEATURE, AI_INCIDENT_POSTMORTEM_FEATURE,
    AI_INCIDENT_PUBLIC_NOTE_FEATURE,
};
use ou_domain_incidents::live_notifications::{LiveNotificationDispatcher, SETUP_REMINDER_SUBJECT};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::policy_runs::user_on_call_pending::USER_ON_CALL_EXECUTE_PENDING;
use ou_domain_incidents::schedule_math::HolidayDates;
use ou_domain_incidents::state::{
    AffectedResourceEntry, AiActivityLogEntry, AiDraftProvider, AlertRecord, CallSummaryStatus,
    DomainError, DraftKind, DraftRequest, HolidayCalendarRecord, IncidentRecord,
    IncidentVideoCallRecord, IncidentsDomainState, IncidentsSharedParts, IncidentsStore,
    ManualClock, NoteAudience, NotificationDispatcher, OnCallPolicyRecord, OnCallStore,
    PostmortemActionItemRecord, PrivacyScope, ProjectRecord, ProviderTranscriptResult,
    ReadinessMethodRecord, ReferenceTranscriptProvider, StateDefinition, StateTimelineRecordKind,
    StoredUserOverride, TranscriptProvider, UserReadinessProfile, WhoWasToldEntry,
};
use ou_domain_incidents::twilio::InMemoryTwilioAccounts;
use ou_domain_incidents::{build_router, LiveAiDraftProvider, PgTranscriptProvider};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_notifications::custom_channel::CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_testkit::TestPgDatabase;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJ: &str = "11111111-1111-4111-8111-111111111111";
const ADA: &str = "22222222-2222-4222-8222-222222222222";
const GRACE: &str = "33333333-3333-4333-8333-333333333333";
const INVITED: &str = "44444444-4444-4444-8444-444444444444";
const INC_1: &str = "55555555-5555-4555-8555-555555555551";
const ALERT_1: &str = "66666666-6666-4666-8666-666666666661";
const INC_STATE: &str = "77777777-7777-4777-8777-777777777771";
const ALERT_STATE: &str = "77777777-7777-4777-8777-777777777772";
const INC_SEV: &str = "88888888-8888-4888-8888-888888888881";
const ALERT_SEV: &str = "88888888-8888-4888-8888-888888888882";
const MON_STATUS: &str = "88888888-8888-4888-8888-888888888883";
const TEAM_1: &str = "99999999-9999-4999-8999-999999999991";
const STATUS_PAGE: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
const GLOBAL_CONFIG_ID: &str = "00000000-0000-0000-0000-000000000000";

async fn fresh_db() -> Result<Option<(TestPgDatabase, PgPool)>, Box<dyn std::error::Error>> {
    Ok(ou_db_pg::testing::fresh_pool().await?)
}

fn pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ))
}

async fn seed_base_project(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "timezone", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{ADA}', 'Ada Lovelace', 'ada@example.com', 'ada-1', 'America/New_York', 1, 'System', now(), now()),
                  ('{GRACE}', NULL, 'grace@example.com', 'grace-2', 'UTC', 1, 'System', now(), now()),
                  ('{INVITED}', 'Pending User', 'pending@example.com', 'pending-3', NULL, 1, 'System', now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{PROJ}', 'Acme Corp', 'acme-corp-1', 1, 'System', now(), now());
           INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{MON_STATUS}', '{PROJ}', 'Operational', 'operational-1', '#16a34a', 1, true, 1, 'System', now(), now());
           INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{INC_STATE}', '{PROJ}', 'Investigating', 'investigating-1', '#dc2626', 1, true, false, false, 1, 'System', now(), now());
           INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{ALERT_STATE}', '{PROJ}', 'Triggered', '#dc2626', 1, true, false, false, 1, 'System', now(), now());
           INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{INC_SEV}', '{PROJ}', 'Critical Incident', 'crit-inc-1', '#dc2626', 1, 1, 'System', now(), now());
           INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{ALERT_SEV}', '{PROJ}', 'Critical Alert', 'crit-alt-1', '#dc2626', 1, 1, 'System', now(), now());
           INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{TEAM_1}', '{PROJ}', 'SRE Primary', 'sre-primary-1', 1, 'System', now(), now());
           INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId", "hasAcceptedInvitation", "invitationAcceptedAt", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{TEAM_1}', '{PROJ}', '{ADA}', true, now(), 1, 'System', now(), now()),
                  (gen_random_uuid(), '{TEAM_1}', '{PROJ}', '{GRACE}', true, now(), 1, 'System', now(), now()),
                  (gen_random_uuid(), '{TEAM_1}', '{PROJ}', '{INVITED}', false, NULL, 1, 'System', now(), now());
           INSERT INTO "Incident" ("_id", "projectId", "title", "description", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{INC_1}', '{PROJ}', 'API Outage', 'Elevated 500s', 'api-outage-1', '{INC_STATE}', '{INC_SEV}', 1, 'INC-1', 1, 'System', now(), now());
           INSERT INTO "Alert" ("_id", "projectId", "title", "description", "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{ALERT_1}', '{PROJ}', 'High Latency', 'p99 > 2s', '{ALERT_STATE}', '{ALERT_SEV}', 1, 'ALT-1', 1, 'System', now(), now());
           INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{STATUS_PAGE}', '{PROJ}', 'Public Status', 'public-status-1', 1, 'System', now(), now());"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

// ============================================================================
// 1. Affected Resources (all 18 tables, NetworkDevice subtitle, isArchived, NetworkSite)
// ============================================================================

#[tokio::test]
async fn pg_affected_resources_across_all_18_tables_and_subtitles() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_db().await?);
    seed_base_project(&pool).await?;
    let store = PgIncidentsStore::new(pool.clone());

    // Seed all 18 resource kinds (mixing camelCase & PascalCase dispatch).
    let kinds = [
        ("monitor", "Checkout Monitor", Some("https://api.example")),
        ("Host", "prod-web-01", Some("10.0.0.1")),
        ("networkDevice", "core-sw-01", Some("core-sw-01.dc1.local")),
        ("KubernetesCluster", "prod-eks", Some("us-east-1")),
        ("databaseServer", "pg-primary", Some("Primary DB")),
        ("CloudResource", "s3-assets", None),
        ("Service", "billing-api", Some("Payments")),
        ("dockerHost", "docker-01", None),
        ("PodmanHost", "podman-01", None),
        ("proxmoxCluster", "pve-01", None),
        ("OpenStackCloud", "os-east", None),
        ("vmwareVCenter", "vcenter-01", None),
        ("XcpNgPool", "xcp-01", None),
        ("cephCluster", "ceph-01", None),
        ("StorageArray", "san-01", None),
        ("dockerSwarmCluster", "swarm-01", None),
        ("IoTFleet", "sensors-01", None),
        ("networkSite", "dc-frankfurt", Some("EU-Central")),
    ];

    let mut ids = HashMap::new();
    for (kind, name, subtitle) in kinds {
        let id = Uuid::new_v4().to_string();
        store
            .upsert_affected_resource(AffectedResourceEntry {
                id: id.clone(),
                project_id: PROJ.to_string(),
                kind: kind.to_string(),
                name: name.to_string(),
                subtitle: subtitle.map(str::to_string),
                ..AffectedResourceEntry::default()
            })
            .await?;
        ids.insert(name.to_string(), id);
    }

    // Add a second NetworkDevice whose hostname equals its name case-insensitively -> subtitle must be None.
    let same_host_dev_id = Uuid::new_v4().to_string();
    store
        .upsert_affected_resource(AffectedResourceEntry {
            id: same_host_dev_id.clone(),
            project_id: PROJ.to_string(),
            kind: "networkDevice".to_string(),
            name: "edge-fw-02".to_string(),
            subtitle: Some("EDGE-FW-02".to_string()),
            ..AffectedResourceEntry::default()
        })
        .await?;

    // Add an archived Host and a soft-deleted NetworkSite -> both must be excluded from list.
    let archived_host_id = Uuid::new_v4();
    store
        .upsert_affected_resource(AffectedResourceEntry {
            id: archived_host_id.to_string(),
            project_id: PROJ.to_string(),
            kind: "host".to_string(),
            name: "retired-host".to_string(),
            subtitle: None,
            ..AffectedResourceEntry::default()
        })
        .await?;
    sqlx::query(r#"UPDATE "Host" SET "isArchived" = true WHERE "_id" = $1"#)
        .bind(archived_host_id)
        .execute(&pool)
        .await?;

    let deleted_site_id = Uuid::new_v4();
    store
        .upsert_affected_resource(AffectedResourceEntry {
            id: deleted_site_id.to_string(),
            project_id: PROJ.to_string(),
            kind: "NetworkSite".to_string(),
            name: "deleted-dc".to_string(),
            subtitle: None,
            ..AffectedResourceEntry::default()
        })
        .await?;
    sqlx::query(r#"UPDATE "NetworkSite" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(deleted_site_id)
        .execute(&pool)
        .await?;

    // Unknown resource kind is refused with BadData.
    let err = store
        .upsert_affected_resource(AffectedResourceEntry {
            id: Uuid::new_v4().to_string(),
            project_id: PROJ.to_string(),
            kind: "printer".to_string(),
            name: "Office Printer".to_string(),
            subtitle: None,
            ..AffectedResourceEntry::default()
        })
        .await;
    assert!(matches!(err, Err(DomainError::BadData(_))), "{err:?}");

    // Non-UUID project_id returns empty without failing.
    assert!(store
        .list_affected_resources("not-a-uuid")
        .await?
        .is_empty());

    let listed = store.list_affected_resources(PROJ).await?;
    assert_eq!(
        listed.len(),
        19,
        "expected 18 kinds + 1 extra NetworkDevice"
    );
    assert!(!listed.iter().any(|r| r.name == "retired-host"));
    assert!(!listed.iter().any(|r| r.name == "deleted-dc"));

    let host = listed
        .iter()
        .find(|r| r.name == "prod-web-01")
        .ok_or("missing host")?;
    assert_eq!(host.kind, "host");
    assert_eq!(host.subtitle.as_deref(), Some("10.0.0.1"));

    let net_dev = listed
        .iter()
        .find(|r| r.name == "core-sw-01")
        .ok_or("missing core-sw-01")?;
    assert_eq!(net_dev.kind, "networkDevice");
    assert_eq!(net_dev.subtitle.as_deref(), Some("core-sw-01.dc1.local"));

    let same_dev = listed
        .iter()
        .find(|r| r.id == same_host_dev_id)
        .ok_or("missing edge-fw-02")?;
    assert_eq!(same_dev.subtitle, None);

    let site = listed
        .iter()
        .find(|r| r.name == "dc-frankfurt")
        .ok_or("missing NetworkSite")?;
    assert_eq!(site.kind, "networkSite");
    assert_eq!(site.subtitle.as_deref(), Some("EU-Central"));

    Ok(())
}

// ============================================================================
// 2. Who Was Told (all 8 notification log tables, statusPageId IS NULL, User join)
// ============================================================================

#[tokio::test]
async fn pg_who_was_told_across_all_eight_notification_log_tables() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_db().await?);
    seed_base_project(&pool).await?;
    let store = PgIncidentsStore::new(pool.clone());

    let base_time = Utc
        .with_ymd_and_hms(2026, 6, 10, 12, 0, 0)
        .single()
        .ok_or("invalid time")?;

    // Insert via direct SQL across all 8 notification log tables to verify exact Node schema reads:
    // 1. EmailLog (with ADA -> name 'Ada Lovelace', plus a statusPageId row that MUST be excluded)
    // 2. SmsLog (with GRACE -> NULL name, falls back to email 'grace@example.com')
    // 3. CallLog (no userId -> falls back to toNumber '+14155550199')
    // 4. PushNotificationLog (no userId -> falls back to deviceName 'Ada iPhone')
    // 5. WhatsAppLog (no userId -> toNumber '+14155550188')
    // 6. TelegramLog (no userId -> toChatId 'chat-98765')
    // 7. WebhookLog (no userId -> extracts URL host 'hooks.partner.example')
    // 8. WorkspaceNotificationLog ('SendMessage' included; 'CreateChannel' excluded!)
    let email_id = Uuid::new_v4();
    let status_page_email_id = Uuid::new_v4();
    let sms_id = Uuid::new_v4();
    let call_id = Uuid::new_v4();
    let push_id = Uuid::new_v4();
    let wa_id = Uuid::new_v4();
    let tg_id = Uuid::new_v4();
    let wh_id = Uuid::new_v4();
    let ws_send_id = Uuid::new_v4();
    let ws_other_id = Uuid::new_v4();

    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "EmailLog" ("_id", "projectId", "incidentId", "userId", "toEmail", "subject", "status", "version", "createdAt", "updatedAt")
           VALUES ('{email_id}', '{PROJ}', '{INC_1}', '{ADA}', 'ada@example.com', 'Incident INC-1', 'Success', 1, '2026-06-10T12:08:00Z', '2026-06-10T12:08:00Z');
           INSERT INTO "EmailLog" ("_id", "projectId", "incidentId", "statusPageId", "toEmail", "subject", "status", "version", "createdAt", "updatedAt")
           VALUES ('{status_page_email_id}', '{PROJ}', '{INC_1}', '{STATUS_PAGE}', 'sub@customer.com', 'Status Update', 'Success', 1, '2026-06-10T12:09:00Z', '2026-06-10T12:09:00Z');
           INSERT INTO "SmsLog" ("_id", "projectId", "incidentId", "userId", "toNumber", "status", "version", "createdAt", "updatedAt")
           VALUES ('{sms_id}', '{PROJ}', '{INC_1}', '{GRACE}', '+14155550101', 'Success', 1, '2026-06-10T12:07:00Z', '2026-06-10T12:07:00Z');
           INSERT INTO "CallLog" ("_id", "projectId", "incidentId", "toNumber", "callData", "status", "version", "createdAt", "updatedAt")
           VALUES ('{call_id}', '{PROJ}', '{INC_1}', '+14155550199', '{{}}'::jsonb, 'Success', 1, '2026-06-10T12:06:00Z', '2026-06-10T12:06:00Z');
           INSERT INTO "PushNotificationLog" ("_id", "projectId", "incidentId", "title", "deviceName", "status", "version", "createdAt", "updatedAt")
           VALUES ('{push_id}', '{PROJ}', '{INC_1}', 'Page', 'Ada iPhone', 'Success', 1, '2026-06-10T12:05:00Z', '2026-06-10T12:05:00Z');
           INSERT INTO "WhatsAppLog" ("_id", "projectId", "incidentId", "toNumber", "status", "version", "createdAt", "updatedAt")
           VALUES ('{wa_id}', '{PROJ}', '{INC_1}', '+14155550188', 'Error', 1, '2026-06-10T12:04:00Z', '2026-06-10T12:04:00Z');
           INSERT INTO "TelegramLog" ("_id", "projectId", "incidentId", "toChatId", "status", "version", "createdAt", "updatedAt")
           VALUES ('{tg_id}', '{PROJ}', '{INC_1}', 'chat-98765', 'Success', 1, '2026-06-10T12:03:00Z', '2026-06-10T12:03:00Z');
           INSERT INTO "WebhookLog" ("_id", "projectId", "incidentId", "webhookUrl", "status", "version", "createdAt", "updatedAt")
           VALUES ('{wh_id}', '{PROJ}', '{INC_1}', 'https://hooks.partner.example/v1/notify', 'Success', 1, '2026-06-10T12:02:00Z', '2026-06-10T12:02:00Z');
           INSERT INTO "WorkspaceNotificationLog" ("_id", "projectId", "incidentId", "workspaceType", "actionType", "channelName", "status", "version", "createdAt", "updatedAt")
           VALUES ('{ws_send_id}', '{PROJ}', '{INC_1}', 'Slack', 'SendMessage', '#incidents', 'Success', 1, '2026-06-10T12:01:00Z', '2026-06-10T12:01:00Z'),
                  ('{ws_other_id}', '{PROJ}', '{INC_1}', 'Slack', 'CreateChannel', '#inc-1', 'Success', 1, '2026-06-10T12:00:30Z', '2026-06-10T12:00:30Z');"#
    )))
    .execute(&pool)
    .await?;

    let rows = store.list_who_was_told(PROJ, "incident", INC_1).await?;
    assert_eq!(
        rows.len(),
        8,
        "all 8 channels without statusPage/non-SendMessage"
    );
    // Descending order by createdAt:
    let got_ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        got_ids,
        vec![
            email_id.to_string(),
            sms_id.to_string(),
            call_id.to_string(),
            push_id.to_string(),
            wa_id.to_string(),
            tg_id.to_string(),
            wh_id.to_string(),
            ws_send_id.to_string(),
        ]
    );
    assert_eq!(rows[0].recipient_label, "Ada Lovelace");
    assert_eq!(rows[1].recipient_label, "grace@example.com");
    assert_eq!(rows[2].recipient_label, "+14155550199");
    assert_eq!(rows[3].recipient_label, "Ada iPhone");
    assert_eq!(rows[4].recipient_label, "+14155550188");
    assert_eq!(rows[5].recipient_label, "chat-98765");
    assert_eq!(rows[6].recipient_label, "hooks.partner.example");
    assert_eq!(rows[7].channel, "Slack");
    assert_eq!(rows[7].recipient_label, "#incidents");

    // Roundtrip via `add_who_was_told` for an alert across Email & MicrosoftTeams + upsert conflict.
    let alert_email_id = Uuid::new_v4().to_string();
    let alert_teams_id = Uuid::new_v4().to_string();
    store
        .add_who_was_told(WhoWasToldEntry {
            id: alert_email_id.clone(),
            project_id: PROJ.to_string(),
            record_kind: "alert".to_string(),
            record_id: ALERT_1.to_string(),
            channel: "email".to_string(),
            recipient_label: "ops@example.com".to_string(),
            status: "Pending".to_string(),
            sent_at: base_time,
            restricted: false,
            ..WhoWasToldEntry::default()
        })
        .await?;
    // Upsert updates status in place.
    store
        .add_who_was_told(WhoWasToldEntry {
            id: alert_email_id.clone(),
            project_id: PROJ.to_string(),
            record_kind: "alert".to_string(),
            record_id: ALERT_1.to_string(),
            channel: "Email".to_string(),
            recipient_label: "ops@example.com".to_string(),
            status: "Success".to_string(),
            sent_at: base_time,
            restricted: false,
            ..WhoWasToldEntry::default()
        })
        .await?;
    store
        .add_who_was_told(WhoWasToldEntry {
            id: alert_teams_id.clone(),
            project_id: PROJ.to_string(),
            record_kind: "alert".to_string(),
            record_id: ALERT_1.to_string(),
            channel: "MicrosoftTeams".to_string(),
            recipient_label: "War Room".to_string(),
            status: "Success".to_string(),
            sent_at: base_time + Duration::minutes(1),
            restricted: false,
            ..WhoWasToldEntry::default()
        })
        .await?;

    let alert_rows = store.list_who_was_told(PROJ, "alert", ALERT_1).await?;
    assert_eq!(alert_rows.len(), 2);
    assert_eq!(alert_rows[0].id, alert_teams_id);
    assert_eq!(alert_rows[0].channel, "MicrosoftTeams");
    assert_eq!(alert_rows[1].id, alert_email_id);
    assert_eq!(alert_rows[1].status, "Success");

    Ok(())
}

// ============================================================================
// 3. AI Activity Logs (AIRun, AIAgentTaskPullRequest, AutoRemediationSuggestion, RunnerJob)
// ============================================================================

#[tokio::test]
async fn pg_ai_activity_logs_across_tables_and_incident_over_alert_precedence() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_db().await?);
    seed_base_project(&pool).await?;
    let store = PgIncidentsStore::new(pool.clone());

    let inv_both_id = Uuid::new_v4();
    let fix_task_parent_id = Uuid::new_v4();
    let fix_task_reply_id = Uuid::new_v4();
    let pr_id = Uuid::new_v4();
    let suggestion_id = Uuid::new_v4();
    let cmd_via_sugg_id = Uuid::new_v4();
    let cmd_via_payload_id = Uuid::new_v4();
    let cmd_manual_ignored_id = Uuid::new_v4();

    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"-- Investigation with BOTH incident & alert IDs -> incident wins!
           INSERT INTO "AIRun" ("_id", "projectId", "runType", "status", "humanVerdict", "modelName", "analysisTldr", "triggeredByIncidentId", "triggeredByAlertId", "version", "createdAt", "updatedAt")
           VALUES ('{inv_both_id}', '{PROJ}', 'Investigation', 'Completed', 'confirmed', 'claude-sonnet', 'Connection pool leak', '{INC_1}', '{ALERT_1}', 1, '2026-06-10T10:05:00Z', '2026-06-10T10:05:00Z');

           -- FixTask parent (codeTaskId IS NULL) + reply (codeTaskId = parent) with PR attached to reply
           INSERT INTO "AIRun" ("_id", "projectId", "runType", "status", "modelName", "title", "triggeredByIncidentId", "version", "createdAt", "updatedAt")
           VALUES ('{fix_task_parent_id}', '{PROJ}', 'CodeFix', 'Completed', 'gpt-4o', 'Cap pool size', '{INC_1}', 1, '2026-06-10T10:04:00Z', '2026-06-10T10:04:00Z');
           INSERT INTO "AIRun" ("_id", "projectId", "runType", "status", "codeTaskId", "triggeredByIncidentId", "version", "createdAt", "updatedAt")
           VALUES ('{fix_task_reply_id}', '{PROJ}', 'CodeFix', 'Completed', '{fix_task_parent_id}', '{INC_1}', 1, '2026-06-10T10:04:30Z', '2026-06-10T10:04:30Z');
           INSERT INTO "AIAgentTaskPullRequest" ("_id", "projectId", "aiRunId", "title", "productionStatus", "productionSummary", "version", "createdAt", "updatedAt")
           VALUES ('{pr_id}', '{PROJ}', '{fix_task_reply_id}', 'PR #42', 'verified', 'Error rate dropped to 0%', 1, '2026-06-10T10:04:45Z', '2026-06-10T10:04:45Z');

           -- AutoRemediationSuggestion for alert
           INSERT INTO "AutoRemediationSuggestion" ("_id", "projectId", "alertId", "status", "executionMode", "verificationStatus", "rationaleMarkdown", "ruleNameSnapshot", "version", "createdAt", "updatedAt")
           VALUES ('{suggestion_id}', '{PROJ}', '{ALERT_1}', 'Executed', 'Automatic', 'holding', 'Restarted stuck worker', 'Restart Worker Rule', 1, '2026-06-10T10:03:00Z', '2026-06-10T10:03:00Z');

           -- RunnerJob (AiRemediation via suggestion), RunnerJob (AiInvestigation via payload), and non-AI Manual RunnerJob (excluded!)
           INSERT INTO "RunnerJob" ("_id", "projectId", "stepId", "stepType", "status", "script", "timeoutInMs", "claimDeadlineAt", "origin", "autoRemediationSuggestionId", "payload", "version", "createdAt", "updatedAt")
           VALUES ('{cmd_via_sugg_id}', '{PROJ}', 'step-1', 'Script', 'Succeeded', 'kubectl rollout restart', 30000, now(), 'AiRemediation', '{suggestion_id}', '{{"displayCommand":"kubectl rollout restart deploy/api"}}'::jsonb, 1, '2026-06-10T10:02:00Z', '2026-06-10T10:02:00Z'),
                  ('{cmd_via_payload_id}', '{PROJ}', 'step-2', 'Script', 'Succeeded', 'df -h', 30000, now(), 'AiInvestigation', NULL, '{{"incidentId":"{INC_1}","alertId":"{ALERT_1}","model":"gpt-4o-mini"}}'::jsonb, 1, '2026-06-10T10:01:00Z', '2026-06-10T10:01:00Z'),
                  ('{cmd_manual_ignored_id}', '{PROJ}', 'step-3', 'Script', 'Succeeded', 'echo hi', 30000, now(), 'Manual', NULL, '{{"incidentId":"{INC_1}"}}'::jsonb, 1, '2026-06-10T10:00:00Z', '2026-06-10T10:00:00Z');"#
    )))
    .execute(&pool)
    .await?;

    let logs = store.list_ai_activity_logs(PROJ).await?;
    assert_eq!(logs.len(), 5, "reply CodeFix and Manual RunnerJob excluded");

    assert_eq!(logs[0].id, inv_both_id.to_string());
    assert_eq!(logs[0].kind, "Investigation");
    assert_eq!(logs[0].subject_kind, "incident");
    assert_eq!(logs[0].subject_id, INC_1);
    assert_eq!(logs[0].outcome, "confirmed");
    assert_eq!(logs[0].model, "claude-sonnet");
    assert_eq!(logs[0].summary, "Connection pool leak");

    assert_eq!(logs[1].id, fix_task_parent_id.to_string());
    assert_eq!(logs[1].kind, "FixTask");
    assert_eq!(logs[1].outcome, "verified");
    assert_eq!(logs[1].summary, "Error rate dropped to 0%");

    assert_eq!(logs[2].id, suggestion_id.to_string());
    assert_eq!(logs[2].kind, "Fix");
    assert_eq!(logs[2].subject_kind, "alert");
    assert_eq!(logs[2].subject_id, ALERT_1);
    assert_eq!(logs[2].outcome, "holding");

    assert_eq!(logs[3].id, cmd_via_sugg_id.to_string());
    assert_eq!(logs[3].kind, "Command");
    assert_eq!(logs[3].subject_kind, "alert");
    assert_eq!(logs[3].summary, "kubectl rollout restart deploy/api");

    assert_eq!(logs[4].id, cmd_via_payload_id.to_string());
    assert_eq!(logs[4].kind, "Command");
    assert_eq!(logs[4].subject_kind, "incident");
    assert_eq!(logs[4].subject_id, INC_1);
    assert_eq!(logs[4].model, "gpt-4o-mini");
    assert_eq!(logs[4].summary, "df -h");

    // Verify `add_ai_activity_log` roundtrip for Fix & Command.
    let new_fix_id = Uuid::new_v4().to_string();
    let new_cmd_id = Uuid::new_v4().to_string();
    let t = Utc
        .with_ymd_and_hms(2026, 6, 10, 11, 0, 0)
        .single()
        .ok_or("invalid time")?;
    store
        .add_ai_activity_log(AiActivityLogEntry {
            id: new_fix_id.clone(),
            project_id: PROJ.to_string(),
            subject_kind: "incident".to_string(),
            subject_id: INC_1.to_string(),
            kind: "Fix".to_string(),
            outcome: "holding".to_string(),
            model: "Restart Rule".to_string(),
            summary: "Scaled pods".to_string(),
            created_at: t,
            ..AiActivityLogEntry::default()
        })
        .await?;
    store
        .add_ai_activity_log(AiActivityLogEntry {
            id: new_cmd_id.clone(),
            project_id: PROJ.to_string(),
            subject_kind: "alert".to_string(),
            subject_id: ALERT_1.to_string(),
            kind: "Command".to_string(),
            outcome: "Succeeded".to_string(),
            model: "gpt-4o".to_string(),
            summary: "uptime".to_string(),
            created_at: t + Duration::seconds(10),
            ..AiActivityLogEntry::default()
        })
        .await?;

    let all = store.list_ai_activity_logs(PROJ).await?;
    assert_eq!(all.len(), 7);
    assert_eq!(all[0].id, new_cmd_id);
    assert_eq!(all[0].kind, "Command");
    assert_eq!(all[1].id, new_fix_id);
    assert_eq!(all[1].kind, "Fix");

    // Verify #14407 Finding 3: valid product enum literals stored on AutoRemediationSuggestion & RunnerJob.
    let fix_mode: String = sqlx::query_scalar(
        r#"SELECT "executionMode" FROM "AutoRemediationSuggestion" WHERE "_id" = $1::uuid"#,
    )
    .bind(&new_fix_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(fix_mode, "Suggest");
    let (cmd_step_type, cmd_status): (String, String) =
        sqlx::query_as(r#"SELECT "stepType", "status" FROM "RunnerJob" WHERE "_id" = $1::uuid"#)
            .bind(&new_cmd_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(cmd_step_type, "Bash");
    assert_eq!(cmd_status, "Succeeded");

    // End-to-end HTTP verification of Dashboard contracts for Logs, Insights, Outcomes, and Records (#14083).
    let policy_id = Uuid::new_v4();
    let held_run_id = Uuid::new_v4();
    let ai_insight_id = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "Incident" SET "aiInvestigationDecision" = '{{"code":"monitor_cooldown"}}'::jsonb WHERE "_id" = '{INC_1}';
           INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{policy_id}', '{PROJ}', 'AI Held Policy', 'ai-held-policy', 1, '2026-06-10T09:00:00Z', '2026-06-10T09:00:00Z');
           INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "aiHoldOutcome", "version", "createdAt", "updatedAt")
           VALUES ('{held_run_id}', '{PROJ}', '{policy_id}', '{INC_1}', 'Executed', 'Resolved while held', 'Incident Created', 'Resolved by AI', 1, '2026-06-10T10:06:00Z', '2026-06-10T10:06:00Z');
           INSERT INTO "AIInsight" ("_id", "projectId", "fingerprint", "title", "detailMarkdown", "insightType", "severity", "status", "occurrenceCount", "firstSeenAt", "lastSeenAt", "version", "createdAt", "updatedAt")
           VALUES ('{ai_insight_id}', '{PROJ}', 'fp-checkout-latency', 'Latency drift on checkout', 'p99 rose 3x', 'LatencyRegression', 'High', 'Open', 4, '2026-06-09T10:00:00Z', '2026-06-10T10:00:00Z', 1, '2026-06-10T10:00:00Z', '2026-06-10T10:00:00Z');"#
    )))
    .execute(&pool)
    .await?;

    let auth = Arc::new(InMemoryAuthResolver::new("ai-activity-jwt-secret"));
    auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_global_permissions(
        ADA,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    auth.set_user_tenant_permissions(
        ADA,
        PROJ,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::allow("ProjectAdmin"),
            ],
            is_sso_sign_in_awaited: false,
        },
        vec![TEAM_1.to_string()],
    );
    let session = auth.sign_user_jwt(&UserSessionClaims {
        user_id: ADA.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;
    let oncall_store = Arc::new(PgOnCallStore::new(pool.clone(), "test-secret", None));
    let clock = Arc::new(ManualClock::new(
        Utc.with_ymd_and_hms(2026, 6, 11, 12, 0, 0)
            .single()
            .ok_or("invalid time")?,
    ));
    let state = IncidentsDomainState::new(
        auth,
        Arc::new(PgIncidentsStore::new(pool.clone())),
        oncall_store.clone(),
        Arc::new(ou_domain_incidents::state::ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(
            ou_domain_incidents::state::RecordingNotificationDispatcher::paging_through(
                oncall_store,
            ),
        ),
        "test-secret",
        clock,
        IncidentsSharedParts::in_process(),
    );
    let app = build_router(state);

    let post_json = |app: Router, path: &str, body: Value| {
        let session = session.clone();
        let path = path.to_string();
        async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri(&path)
                .header(HEADER_PROJECT_ID, PROJ)
                .header("authorization", format!("Bearer {session}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))?;
            let resp = app.oneshot(req).await?;
            let status = resp.status();
            let bytes = resp.into_body().collect().await?.to_bytes();
            let val: Value = serde_json::from_slice(&bytes)?;
            Ok::<_, Box<dyn std::error::Error>>((status, val))
        }
    };

    let (st, logs_body) = post_json(app.clone(), "/ai-activity/incident/logs", json!({})).await?;
    assert_eq!(st, StatusCode::OK, "{logs_body}");
    assert_eq!(logs_body["subjectKind"], "incident");
    assert_eq!(logs_body["hiddenKinds"], json!([]));
    assert!(logs_body["entries"]
        .as_array()
        .is_some_and(|e| e.len() >= 3));
    assert!(logs_body["entries"].as_array().is_some_and(|arr| {
        arr.iter()
            .any(|e| e["kind"] == "FixTask" && e["production"]["status"] == "verified")
    }));

    let (st, ins_body) =
        post_json(app.clone(), "/ai-activity/incident/insights", json!({})).await?;
    assert_eq!(st, StatusCode::OK, "{ins_body}");
    assert_eq!(ins_body["subjectKind"], "incident");
    assert_eq!(ins_body["fixesHidden"], false);
    assert_eq!(ins_body["totals"]["investigations"], 1);
    assert_eq!(ins_body["totals"]["fixTasks"], 1);
    assert_eq!(ins_body["fixTaskOutcomes"]["pullRequestsOpened"], 1);
    assert_eq!(ins_body["trend"].as_array().map(Vec::len), Some(30));
    assert_eq!(
        ins_body["preventiveInsights"][0]["title"],
        "Latency drift on checkout"
    );

    let (st, out_body) = post_json(app.clone(), "/ai-activity/outcomes", json!({})).await?;
    assert_eq!(st, StatusCode::OK, "{out_body}");
    assert_eq!(out_body["pages"]["resolvedByAi"], 1);
    assert_eq!(out_body["pullRequestFixes"]["verified"], 1);
    assert_eq!(out_body["rootCauses"]["confirmed"], 1);
    assert_eq!(out_body["weeks"].as_array().map(Vec::len), Some(12));

    let (st, rec_body) = post_json(
        app,
        "/ai-activity/outcomes/records",
        json!({ "part": "pages", "outcome": "resolvedByAi" }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{rec_body}");
    assert_eq!(rec_body["total"], 1);
    assert_eq!(rec_body["records"][0]["id"], held_run_id.to_string());
    assert_eq!(rec_body["nextSkip"], Value::Null);

    Ok(())
}

// ============================================================================
// 4. User Readiness (all 10 method tables, custom channel, masking, 3-strike, coverage, reminder)
// ============================================================================

#[tokio::test]
async fn pg_user_readiness_methods_masking_undelivered_coverage_and_reminders() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_db().await?);
    seed_base_project(&pool).await?;
    // A server whose license includes custom channels: readiness counts the one that is on.
    let store = PgOnCallStore::new(pool.clone(), "test-secret", None)
        .with_enterprise_features(Arc::new(EveryFeature));

    // Enable allowUnverifiedAdminPhoneNotifications on GlobalConfig.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "GlobalConfig" ("_id", "allowUnverifiedAdminPhoneNotifications", "version", "createdAt", "updatedAt")
           VALUES ('{GLOBAL_CONFIG_ID}', true, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET "allowUnverifiedAdminPhoneNotifications" = true;"#
    )))
    .execute(&pool)
    .await?;

    // Seed all 10 personal method tables + enabled CustomNotificationChannel for ADA.
    let push_id = Uuid::new_v4();
    let email_id = Uuid::new_v4();
    let slack_id = Uuid::new_v4();
    let teams_id = Uuid::new_v4();
    let mm_id = Uuid::new_v4();
    let sms_id = Uuid::new_v4();
    let call_id = Uuid::new_v4();
    let wa_id = Uuid::new_v4();
    let tg_id = Uuid::new_v4();
    let webhook_id = Uuid::new_v4();
    let custom_id = Uuid::new_v4();

    // Also seed an execution log + user on-call log so we can insert 3-strike UserOnCallLogTimeline rows.
    let exec_id = Uuid::new_v4();
    let exec_tl_id = Uuid::new_v4();
    let uocl_id = Uuid::new_v4();

    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserPush" ("_id", "projectId", "userId", "deviceToken", "deviceType", "deviceName", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ('{push_id}', '{PROJ}', '{ADA}', 'ExponentPushToken[secret123]', 'iOS', 'Ada iPhone', true, 1, now(), now());
           INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "verificationCode", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ('{email_id}', '{PROJ}', '{ADA}', 'ada.lovelace@example.com', '123456', true, 1, now(), now());
           INSERT INTO "UserSlack" ("_id", "projectId", "userId", "slackUserName", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ('{slack_id}', '{PROJ}', '{ADA}', '@ada', true, 1, now(), now());
           INSERT INTO "UserMicrosoftTeams" ("_id", "projectId", "userId", "microsoftTeamsUserName", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ('{teams_id}', '{PROJ}', '{ADA}', 'ada@contoso.com', true, 1, now(), now());
           INSERT INTO "UserMattermost" ("_id", "projectId", "userId", "mattermostUserName", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ('{mm_id}', '{PROJ}', '{ADA}', 'ada_mm', true, 1, now(), now());
           INSERT INTO "UserSMS" ("_id", "projectId", "userId", "phone", "verificationCode", "isVerified", "isAddedByAdmin", "version", "createdAt", "updatedAt")
           VALUES ('{sms_id}', '{PROJ}', '{ADA}', '+14155551234', '123456', false, true, 1, now(), now());
           INSERT INTO "UserCall" ("_id", "projectId", "userId", "phone", "verificationCode", "isVerified", "isAddedByAdmin", "version", "createdAt", "updatedAt")
           VALUES ('{call_id}', '{PROJ}', '{ADA}', '+14155559876', '123456', false, true, 1, now(), now());
           INSERT INTO "UserWhatsApp" ("_id", "projectId", "userId", "phone", "verificationCode", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ('{wa_id}', '{PROJ}', '{ADA}', '+14155557777', '123456', true, 1, now(), now());
           INSERT INTO "UserTelegram" ("_id", "projectId", "userId", "telegramUserHandle", "verificationCode", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ('{tg_id}', '{PROJ}', '{ADA}', 'ada_tg', '123456', true, 1, now(), now());
           INSERT INTO "UserWebhook" ("_id", "projectId", "userId", "name", "webhookUrl", "version", "createdAt", "updatedAt")
           VALUES ('{webhook_id}', '{PROJ}', '{ADA}', 'My Pager Bridge', 'https://super-secret.internal/token/xyz', 1, now(), now());
           INSERT INTO "CustomNotificationChannel" ("_id", "name", "secret", "isEnabled", "pageEveryoneByDefault", "version", "createdAt", "updatedAt")
           VALUES ('{custom_id}', 'Ops Relay', 'sec-1', true, true, 1, now(), now());

           -- Coverage rules: cover When incident on-call policy is executed on INC_SEV via email, opt-out alert rule on ALERT_SEV
           INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType", "incidentSeverityId", "userEmailId", "notifyAfterMinutes", "isOptOut", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{ADA}', 'When incident on-call policy is executed', '{INC_SEV}', '{email_id}', 0, false, 1, now(), now());
           INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType", "alertSeverityId", "notifyAfterMinutes", "isOptOut", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{ADA}', 'When alert on-call policy is executed', '{ALERT_SEV}', 0, true, 1, now(), now());

           -- Execution scaffolding + 2 recent errors on UserEmail (below 3-strike threshold)
           INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "status", "statusMessage", "userNotificationEventType", "version", "createdAt", "updatedAt")
           VALUES ('{exec_id}', '{PROJ}', 'Executing', 'Started', 'Incident Created', 1, now(), now());
           INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "projectId", "onCallDutyPolicyExecutionLogId", "userNotificationEventType", "status", "statusMessage", "version", "createdAt", "updatedAt")
           VALUES ('{exec_tl_id}', '{PROJ}', '{exec_id}', 'Incident Created', 'Executing', 'Paging', 1, now(), now());
           INSERT INTO "UserOnCallLog" ("_id", "projectId", "userId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage", "userNotificationEventType", "version", "createdAt", "updatedAt")
           VALUES ('{uocl_id}', '{PROJ}', '{ADA}', '{exec_id}', '{exec_tl_id}', 'Executing', 'Paging', 'Incident Created', 1, now(), now());
           INSERT INTO "UserOnCallLogTimeline" ("_id", "projectId", "userId", "userNotificationLogId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userNotificationEventType", "status", "statusMessage", "userEmailId", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{ADA}', '{uocl_id}', '{exec_id}', '{exec_tl_id}', 'Incident Created', 'Error', 'Delivery status: Bounced. Provider error code: 5.1.1.', '{email_id}', 1, now() - interval '3 hours', now()),
                  (gen_random_uuid(), '{PROJ}', '{ADA}', '{uocl_id}', '{exec_id}', '{exec_tl_id}', 'Incident Created', 'Error', 'Delivery status: Bounced. Provider error code: 5.1.1.', '{email_id}', 1, now() - interval '2 hours', now());"#
    )))
    .execute(&pool)
    .await?;

    // Unaccepted TeamMember (INVITED) is excluded from list and returns None from get.
    assert!(store.get_user_readiness(PROJ, INVITED).await?.is_none());
    let list = store.list_user_readiness(PROJ).await?;
    assert_eq!(list.len(), 2, "only ADA and GRACE accepted invitations");

    let ada = store
        .get_user_readiness(PROJ, ADA)
        .await?
        .ok_or("missing ADA readiness")?;
    assert_eq!(ada.user_name, "Ada Lovelace");
    assert_eq!(ada.user_email, "ada@example.com");
    assert_eq!(ada.timezone.as_deref(), Some("America/New_York"));
    assert_eq!(ada.team_ids, vec![TEAM_1.to_string()]);
    assert_eq!(ada.methods.len(), 11, "10 personal + 1 custom channel");
    // Without such a license, none: no page reaches a custom channel then.
    let unlicensed = PgOnCallStore::new(pool.clone(), "test-secret", None)
        .get_user_readiness(PROJ, ADA)
        .await?
        .ok_or("missing ADA readiness")?;
    assert_eq!(
        unlicensed.methods.len(),
        10,
        "10 personal, no custom channel"
    );
    assert!(unlicensed
        .methods
        .iter()
        .all(|method| method.method_id != custom_id.to_string()));

    // Verify masking & webhookUrl non-leakage & allowUnverifiedAdminPhoneNotifications.
    let email_m = ada
        .methods
        .iter()
        .find(|m| m.method_id == email_id.to_string())
        .ok_or("missing email")?;
    assert!(email_m.masked_identifier.contains("•••"), "{email_m:?}");
    assert!(!email_m.masked_identifier.contains("ada.lovelace"));
    assert!(
        !email_m.is_undelivered,
        "2 errors is below 3-strike threshold"
    );

    let sms_m = ada
        .methods
        .iter()
        .find(|m| m.method_id == sms_id.to_string())
        .ok_or("missing sms")?;
    assert!(sms_m.masked_identifier.contains("•••"));
    assert!(sms_m.masked_identifier.ends_with("1234"));
    assert!(sms_m.is_added_by_admin);
    assert!(sms_m.is_usable_unverified);

    let webhook_m = ada
        .methods
        .iter()
        .find(|m| m.method_id == webhook_id.to_string())
        .ok_or("missing webhook")?;
    assert_eq!(webhook_m.masked_identifier, "My•••");
    assert!(!webhook_m.masked_identifier.contains("super-secret"));

    // Verify coverage grid & opt-out.
    let inc_created_cov = ada
        .coverage
        .iter()
        .find(|c| {
            c.rule_type == "When incident on-call policy is executed"
                && c.severity_id.as_deref() == Some(INC_SEV)
        })
        .ok_or("missing inc coverage")?;
    assert!(inc_created_cov.has_rule);
    assert!(!inc_created_cov.is_opt_out);

    let alert_created_cov = ada
        .coverage
        .iter()
        .find(|c| {
            c.rule_type == "When alert on-call policy is executed"
                && c.severity_id.as_deref() == Some(ALERT_SEV)
        })
        .ok_or("missing alert coverage")?;
    assert!(!alert_created_cov.has_rule);
    assert!(alert_created_cov.is_opt_out);

    // 3rd consecutive Error -> is_undelivered becomes true!
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "projectId", "userId", "userNotificationLogId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userNotificationEventType", "status", "statusMessage", "userEmailId", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{ADA}', '{uocl_id}', '{exec_id}', '{exec_tl_id}', 'Incident Created', 'Error', 'Delivery status: Bounced. Provider error code: 5.1.1.', '{email_id}', 1, now() - interval '1 hour', now());"#
    )))
    .execute(&pool)
    .await?;
    let ada_3 = store
        .get_user_readiness(PROJ, ADA)
        .await?
        .ok_or("missing ADA")?;
    let email_3 = ada_3
        .methods
        .iter()
        .find(|m| m.method_id == email_id.to_string())
        .ok_or("missing email")?;
    assert!(
        email_3.is_undelivered,
        "3 consecutive errors => undelivered"
    );

    // Newer 'Sent' row clears is_undelivered!
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "projectId", "userId", "userNotificationLogId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userNotificationEventType", "status", "statusMessage", "userEmailId", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{ADA}', '{uocl_id}', '{exec_id}', '{exec_tl_id}', 'Incident Created', 'Sent', 'Delivered', '{email_id}', 1, now(), now());"#
    )))
    .execute(&pool)
    .await?;
    let ada_recovered = store
        .get_user_readiness(PROJ, ADA)
        .await?
        .ok_or("missing ADA")?;
    let email_rec = ada_recovered
        .methods
        .iter()
        .find(|m| m.method_id == email_id.to_string())
        .ok_or("missing email")?;
    assert!(!email_rec.is_undelivered, "newer Sent clears 3-strike");

    // Re-upserting the masked profile preserves raw email in UserEmail!
    let mut updated_profile = ada_recovered.clone();
    let reminder_at = Utc::now();
    updated_profile.last_setup_reminder_sent_at = Some(reminder_at);
    store.upsert_user_readiness(updated_profile).await?;
    let raw_email: String =
        sqlx::query_scalar(r#"SELECT "email" FROM "UserEmail" WHERE "_id" = $1"#)
            .bind(email_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(raw_email, "ada.lovelace@example.com");

    // Verify EmailLog fallback on a brand-new PgOnCallStore with empty in-memory map!
    let email_log_time = Utc::now() - Duration::minutes(5);
    sqlx::query(
        r#"INSERT INTO "EmailLog" ("_id", "projectId", "userId", "toEmail", "subject", "status", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), $1, $2, 'ada@example.com', $3, 'Success', 1, $4, $4)"#,
    )
    .bind(Uuid::parse_str(PROJ)?)
    .bind(Uuid::parse_str(ADA)?)
    .bind(SETUP_REMINDER_SUBJECT)
    .bind(email_log_time)
    .execute(&pool)
    .await?;
    let fresh_store = PgOnCallStore::new(pool.clone(), "test-secret", None);
    let from_db = fresh_store
        .get_user_readiness(PROJ, ADA)
        .await?
        .ok_or("missing ADA")?;
    assert!(from_db.last_setup_reminder_sent_at.is_some());

    Ok(())
}

// ============================================================================
// 5. LiveNotificationDispatcher (dispatch_page, dispatch_setup_reminder, refresh_holiday_calendar)
// ============================================================================

#[derive(Debug, Clone)]
struct RecordingMailTransport {
    sent: Arc<Mutex<Vec<EmailMessage>>>,
    fail_with: Arc<Mutex<Option<String>>>,
}

#[async_trait]
impl MailTransport for RecordingMailTransport {
    fn provider_name(&self) -> &'static str {
        "MockSendGrid"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if let Some(err) = self.fail_with.lock().clone() {
            return Err(EmailError::Transport(err));
        }
        self.sent.lock().push(message.clone());
        Ok(Some("mock-msg-id-1".to_string()))
    }
}

#[derive(Debug, Clone)]
struct MockMailTransports {
    sent: Arc<Mutex<Vec<EmailMessage>>>,
    fail_with: Arc<Mutex<Option<String>>>,
}

impl MockMailTransports {
    fn new() -> Self {
        Self {
            sent: Arc::new(Mutex::new(Vec::new())),
            fail_with: Arc::new(Mutex::new(None)),
        }
    }
}

#[async_trait]
impl MailTransports for MockMailTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<StdDuration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(RecordingMailTransport {
            sent: Arc::clone(&self.sent),
            fail_with: Arc::clone(&self.fail_with),
        }))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(RecordingMailTransport {
            sent: Arc::clone(&self.sent),
            fail_with: Arc::clone(&self.fail_with),
        })
    }
}

fn build_test_mail_service(pool: &PgPool) -> (Arc<MailService>, MockMailTransports) {
    let transports = MockMailTransports::new();
    let store = Arc::new(PgEmailStore::new(pg_service(pool)));
    let env = ServerEmailEnvironmentReading {
        is_set: true,
        server_type: Some(EmailServerType::Sendgrid),
        settings: Some(ServerEmailSettings {
            email_server_type: Some("Sendgrid".to_string()),
            sendgrid_api_key: Some("SG.test-key".to_string()),
            sendgrid_from_email: Some("noreply@oneuptime.test".to_string()),
            sendgrid_from_name: Some("OneUptime Test".to_string()),
            ..ServerEmailSettings::default()
        }),
        problems: Vec::new(),
        ignored: Vec::new(),
    };
    let mail = Arc::new(MailService::new(
        store,
        Arc::new(transports.clone()),
        env,
        EmailRenderSettings::default(),
        "https://admin.oneuptime.test".to_string(),
    ));
    (mail, transports)
}

#[tokio::test]
async fn live_notification_dispatcher_pages_reminders_and_ics_refresh() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_db().await?);
    seed_base_project(&pool).await?;

    let (mail_service, transports) = build_test_mail_service(&pool);
    let strict_dispatcher = LiveNotificationDispatcher::new(
        pool.clone(),
        Some(Arc::clone(&mail_service)),
        Arc::new(InMemoryTwilioAccounts::new()),
        "test-secret",
        None,
    );

    // Seed verified UserEmail + immediate UserNotificationRule (When incident created, INC_SEV) for ADA.
    let user_email_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    let exec_id = Uuid::new_v4();
    let exec_tl_id = Uuid::new_v4();
    let uocl_id = Uuid::new_v4();

    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "verificationCode", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ('{user_email_id}', '{PROJ}', '{ADA}', 'ada-oncall@example.com', '123456', true, 1, now(), now());
           INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType", "incidentSeverityId", "userEmailId", "notifyAfterMinutes", "isOptOut", "version", "createdAt", "updatedAt")
           VALUES ('{rule_id}', '{PROJ}', '{ADA}', 'When incident on-call policy is executed', '{INC_SEV}', '{user_email_id}', 0, false, 1, now(), now());
           INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "version", "createdAt", "updatedAt")
           VALUES ('{exec_id}', '{PROJ}', '{INC_1}', 'Executing', 'Started', 'Incident Created', 1, now(), now());
           INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "projectId", "onCallDutyPolicyExecutionLogId", "userNotificationEventType", "status", "statusMessage", "version", "createdAt", "updatedAt")
           VALUES ('{exec_tl_id}', '{PROJ}', '{exec_id}', 'Incident Created', 'Executing', 'Paging', 1, now(), now());
           INSERT INTO "UserOnCallLog" ("_id", "projectId", "userId", "triggeredByIncidentId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage", "userNotificationEventType", "version", "createdAt", "updatedAt")
           VALUES ('{uocl_id}', '{PROJ}', '{ADA}', '{INC_1}', '{exec_id}', '{exec_tl_id}', 'Scheduled', 'Scheduled', 'Incident Created', 1, now(), now());"#
    )))
    .execute(&pool)
    .await?;

    // 1. Successful email page dispatch: updates UserOnCallLogTimeline to 'Sent' and sends email.
    let delivered = strict_dispatcher
        .dispatch_page(PROJ, &exec_id.to_string(), ADA, "API Outage INC-1")
        .await?;
    assert!(delivered);
    {
        let sent = transports.sent.lock();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].to, "ada-oncall@example.com");
        assert!(
            sent[0].subject.contains("API Outage") && sent[0].subject.contains("INC-1"),
            "unexpected incident page email subject: {}",
            sent[0].subject
        );
    }
    let tl_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "UserOnCallLogTimeline"
           WHERE "userNotificationLogId" = $1
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(uocl_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(tl_status, "Sent");

    // 2. Transport failure: updates UserOnCallLogTimeline to 'Error' while still counting as
    //    dispatched (matching Node's UserOnCallLogService: OnCallDutyPolicyExecutionLogTimeline
    //    moves to 'Notification Sent' even when downstream SMTP rejects delivery).
    *transports.fail_with.lock() = Some("SMTP 550 mailbox unavailable".to_string());
    let dispatched_with_transport_error = strict_dispatcher
        .dispatch_page(PROJ, &exec_id.to_string(), ADA, "Retry INC-1")
        .await?;
    assert!(dispatched_with_transport_error);
    let (err_status, err_msg): (String, String) = sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline"
           WHERE "userNotificationLogId" = $1
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(uocl_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(err_status, "Error");
    assert!(err_msg.contains("550"), "{err_msg}");
    let exec_tl_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLogTimeline" WHERE "_id" = $1"#,
    )
    .bind(exec_tl_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(exec_tl_status, "Notification Sent");
    *transports.fail_with.lock() = None;

    // 3. Opt-out rule suppresses delivery cleanly -> Ok(false) and no extra emails sent.
    sqlx::query(r#"UPDATE "UserNotificationRule" SET "isOptOut" = true WHERE "_id" = $1"#)
        .bind(rule_id)
        .execute(&pool)
        .await?;
    let opted_out = strict_dispatcher
        .dispatch_page(PROJ, &exec_id.to_string(), ADA, "Opted-out INC-1")
        .await?;
    assert!(!opted_out);
    assert_eq!(transports.sent.lock().len(), 1);

    // 4. dispatch_setup_reminder loads User.email & Project.name and sends exact subject.
    strict_dispatcher.dispatch_setup_reminder(PROJ, ADA).await?;
    {
        let sent = transports.sent.lock();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1].to, "ada@example.com");
        assert_eq!(sent[1].subject, SETUP_REMINDER_SUBJECT);
        assert!(sent[1].html.contains("Acme Corp"));
    }

    // 4b. Zero-rule fallback (#14407): with no UserNotificationRule rows, select_zero_rule_fallback
    // reads GlobalConfig."disablePushNotifications" (not the non-existent pushNotificationsTurnedOff)
    // and dispatches via the verified email fallback channel.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"DELETE FROM "UserNotificationRule" WHERE "_id" = '{rule_id}';
           INSERT INTO "GlobalConfig" ("_id", "version", "disablePushNotifications", "createdAt", "updatedAt")
           VALUES ('00000000-0000-0000-0000-000000000000', 1, true, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET "disablePushNotifications" = EXCLUDED."disablePushNotifications";
           UPDATE "UserOnCallLog"
              SET "status" = 'Scheduled',
                  "executedNotificationRules" = '{{}}'::jsonb
            WHERE "_id" = '{uocl_id}';"#
    )))
    .execute(&pool)
    .await?;
    let fallback_delivered = strict_dispatcher
        .dispatch_page(PROJ, &exec_id.to_string(), ADA, "Fallback INC-1")
        .await?;
    assert!(fallback_delivered);
    {
        let sent = transports.sent.lock();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[2].to, "ada-oncall@example.com");
        assert!(
            sent[2].subject.contains("API Outage") && sent[2].subject.contains("INC-1"),
            "unexpected fallback incident page email subject: {}",
            sent[2].subject
        );
    }

    // 5. refresh_holiday_calendar: local HTTP server serving RFC 5545 ICS inside the
    //    Node-parity `[today - 90d, today + 365d]` expansion window.
    let today = Utc::now().date_naive();
    let d1 = today + Duration::days(10);
    let d1_end = d1 + Duration::days(1);
    let d2 = today + Duration::days(45);
    let d3_start = today + Duration::days(90);
    let d3_last = d3_start + Duration::days(2);
    let d3_end = d3_start + Duration::days(3);
    let ics_body = format!(
        concat!(
            "BEGIN:VCALENDAR\r\n",
            "VERSION:2.0\r\n",
            "BEGIN:VEVENT\r\n",
            "SUMMARY:New Year's\r\n",
            "  Day\r\n",
            "DTSTART;VALUE=DATE:{}\r\n",
            "DTEND;VALUE=DATE:{}\r\n",
            "BEGIN:VALARM\r\n",
            "TRIGGER:-PT15M\r\n",
            "END:VALARM\r\n",
            "END:VEVENT\r\n",
            "BEGIN:VEVENT\r\n",
            "SUMMARY:Winter Break\r\n",
            "DTSTART;VALUE=DATE:{}\r\n",
            "DTEND;VALUE=DATE:{}\r\n",
            "END:VEVENT\r\n",
            "BEGIN:VEVENT\r\n",
            "SUMMARY:Independence Day\r\n",
            "DTSTART;VALUE=DATE:{}\r\n",
            "DURATION:P1D\r\n",
            "END:VEVENT\r\n",
            "END:VCALENDAR\r\n",
        ),
        d1.format("%Y%m%d"),
        d1_end.format("%Y%m%d"),
        d3_start.format("%Y%m%d"),
        d3_end.format("%Y%m%d"),
        d2.format("%Y%m%d"),
    );
    let app = Router::new().route("/holidays.ics", get(move || async move { ics_body }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cal = HolidayCalendarRecord {
        id: Uuid::new_v4().to_string(),
        project_id: PROJ.to_string(),
        name: "US Holidays".to_string(),
        calendar_url: Some(format!("http://{addr}/holidays.ics")),
        calendar_host: Some("127.0.0.1".to_string()),
        holidays: Vec::new(),
        last_read_at: None,
        last_read_attempt_at: None,
        last_read_error: None,
        last_read_http_status: None,
        next_read_at: None,
    };

    // Default strict SSRF policy blocks loopback.
    let blocked = strict_dispatcher.refresh_holiday_calendar(&cal).await;
    assert!(blocked.is_err(), "strict SSRF policy must block loopback");

    // With loopback allowlisted, fetch succeeds and parses RFC 5545 VEVENTs.
    let allow_loopback = SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
        ..SsrfPolicy::default()
    };
    let loopback_dispatcher = strict_dispatcher.with_calendar_ssrf_policy(allow_loopback);
    let (holidays, status) = loopback_dispatcher.refresh_holiday_calendar(&cal).await?;
    assert_eq!(status, 200);
    assert_eq!(
        holidays,
        vec![
            HolidayDates::new(
                Some("New Year's Day".to_string()),
                d1.format("%Y-%m-%d").to_string(),
                d1.format("%Y-%m-%d").to_string(),
            ),
            HolidayDates::new(
                Some("Independence Day".to_string()),
                d2.format("%Y-%m-%d").to_string(),
                d2.format("%Y-%m-%d").to_string(),
            ),
            HolidayDates::new(
                Some("Winter Break".to_string()),
                d3_start.format("%Y-%m-%d").to_string(),
                d3_last.format("%Y-%m-%d").to_string(),
            ),
        ]
    );

    server.abort();
    Ok(())
}

// ============================================================================
// 6. LiveAiDraftProvider (mock ProjectLlm + live PG for start_code_task)
// ============================================================================

#[derive(Debug, Default)]
struct RecordingProjectLlm {
    requests: Mutex<Vec<AiLogRequest>>,
    enabled_checks: Mutex<Vec<Uuid>>,
    ai_enabled: Mutex<bool>,
    model_name: Mutex<Option<String>>,
    reply_text: Mutex<String>,
}

impl RecordingProjectLlm {
    fn new(model: &str, reply: &str) -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            enabled_checks: Mutex::new(Vec::new()),
            ai_enabled: Mutex::new(true),
            model_name: Mutex::new(Some(model.to_string())),
            reply_text: Mutex::new(reply.to_string()),
        }
    }
}

#[async_trait]
impl ProjectLlm for RecordingProjectLlm {
    async fn assert_project_ai_enabled(&self, project_id: Uuid) -> Result<(), DbError> {
        self.enabled_checks.lock().push(project_id);
        if *self.ai_enabled.lock() {
            Ok(())
        } else {
            Err(DbError::BadData(
                "AI features are disabled for this project.".to_string(),
            ))
        }
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let project_id = request.project_id;
        let feature = request.feature.clone();
        self.requests.lock().push(request);
        let mut log = LlmLogRecord::new(project_id, LlmLogStatus::Success);
        log.feature = Some(feature);
        log.model_name = self.model_name.lock().clone();
        Ok(AiLogResponse {
            content: self.reply_text.lock().clone(),
            tool_calls: None,
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

#[tokio::test]
async fn live_ai_draft_provider_calls_llm_and_queues_code_task_in_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_db().await?);
    seed_base_project(&pool).await?;

    let llm = Arc::new(RecordingProjectLlm::new(
        "claude-3-7-sonnet",
        "Generated draft",
    ));
    let provider = LiveAiDraftProvider::new(llm.clone(), pool.clone());

    // 1. A postmortem draft of the seeded incident.
    let draft_of = |kind: DraftKind, template: Option<&str>| DraftRequest {
        project_id: PROJ.to_string(),
        kind,
        record_id: INC_1.to_string(),
        record_title: "API Outage".to_string(),
        template: template.map(str::to_string),
        reader: InteractionProps::root(),
        llm_provider_id: None,
    };
    let pm = provider
        .generate_draft(&draft_of(
            DraftKind::IncidentPostmortem,
            Some("## Root Cause"),
        ))
        .await?;
    assert_eq!(pm, "Generated draft");

    // 2. Its notes (public and internal).
    let _ = provider
        .generate_draft(&draft_of(
            DraftKind::IncidentNote(NoteAudience::Public),
            None,
        ))
        .await?;
    let _ = provider
        .generate_draft(&draft_of(
            DraftKind::IncidentNote(NoteAudience::Internal),
            Some("## Next Steps"),
        ))
        .await?;

    // 3. summarize_call_transcript (with video call in PG so incident_id is attached):
    // LLM returns structured CallSummary JSON referencing transcript line L1; model name MUST NOT
    // leak into suggested_root_cause (#14087).
    *llm.reply_text.lock() = json!({
        "rootCause": {
            "outcome": "suggested",
            "summary": "Database connection pool reached 100% capacity.",
            "basis": "stated_on_call",
            "lines": ["L1"]
        },
        "findings": [
            { "text": "DB pool hit 100%.", "kind": "confirmed", "lines": ["L1"] },
            { "text": "Uncited guess is downgraded.", "kind": "confirmed", "lines": [] }
        ],
        "stepsTried": [{ "text": "Checked DB pool metrics.", "lines": ["L1"] }],
        "decisions": [{ "text": "Increase pool max size.", "lines": ["L1"] }],
        "actions": [{ "text": "Raise pool limit in Terraform.", "owner": "Alice", "lines": ["L1"] }],
        "openQuestions": [{ "text": "Why did connections spike?", "lines": ["L1"] }]
    })
    .to_string();
    let call_id = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "IncidentVideoCall" ("_id", "projectId", "incidentId", "provider", "joinUrl", "version", "createdAt", "updatedAt")
           VALUES ('{call_id}', '{PROJ}', '{INC_1}', 'Zoom', 'https://zoom.us/j/123', 1, now(), now());"#
    )))
    .execute(&pool)
    .await?;
    let out = provider
        .summarize_call_transcript(PROJ, &call_id.to_string(), "Alice: DB pool hit 100%.", None)
        .await?;
    assert_eq!(
        out.suggested_root_cause.as_deref(),
        Some("Database connection pool reached 100% capacity.")
    );
    assert_ne!(
        out.suggested_root_cause.as_deref(),
        Some("claude-3-7-sonnet")
    );
    assert_eq!(out.summary["version"], json!(1));
    assert_eq!(out.summary["linesRead"], json!(1));
    assert_eq!(out.summary["partsRead"], json!(1));
    assert_eq!(out.summary["rootCause"]["outcome"], json!("Suggested"));
    assert_eq!(out.summary["rootCause"]["basis"], json!("StatedOnCall"));
    assert_eq!(out.summary["rootCause"]["citations"][0]["line"], json!(1));
    assert_eq!(
        out.summary["rootCause"]["citations"][0]["speaker"],
        json!("Alice")
    );
    assert_eq!(
        out.summary["rootCause"]["citations"][0]["text"],
        json!("DB pool hit 100%.")
    );
    assert_eq!(out.summary["findings"][0]["kind"], json!("Confirmed"));
    assert_eq!(out.summary["findings"][1]["kind"], json!("Hypothesis"));
    assert_eq!(out.summary["actions"][0]["owner"], json!("Alice"));

    // Verify uncited root cause is downgraded to NotEnoughDiscussion with suggested_root_cause = None.
    *llm.reply_text.lock() = json!({
        "rootCause": {
            "outcome": "suggested",
            "summary": "Unsubstantiated guess",
            "basis": "stated_on_call",
            "lines": []
        },
        "findings": []
    })
    .to_string();
    let uncited = provider
        .summarize_call_transcript(
            PROJ,
            &call_id.to_string(),
            "Alice: Still looking into it.",
            None,
        )
        .await?;
    assert_eq!(uncited.suggested_root_cause, None);
    assert_eq!(
        uncited.summary["rootCause"]["outcome"],
        json!("NotEnoughDiscussion")
    );
    assert_eq!(uncited.summary["rootCause"]["citations"], json!([]));
    *llm.reply_text.lock() = "Generated draft".to_string();

    // Verify exact AiLogRequest parameters across all 4 calls.
    {
        let reqs = llm.requests.lock();
        assert_eq!(reqs.len(), 5);
        assert_eq!(reqs[0].feature, AI_INCIDENT_POSTMORTEM_FEATURE);
        assert_eq!(reqs[0].max_tokens, Some(8192));
        assert_eq!(reqs[0].temperature, Some(0.2));
        assert_eq!(
            reqs[0].request_timeout_in_ms,
            Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS)
        );
        assert_eq!(reqs[0].request_retries, Some(0));
        assert!(!reqs[0].store_content_previews);
        assert_eq!(reqs[0].incident_id, Some(Uuid::parse_str(INC_1)?));
        assert!(reqs[0].messages[0]
            .content
            .ends_with("TEMPLATE TO FILL (use this exact structure):\n\n## Root Cause"));
        assert!(reqs[0].messages[1]
            .content
            .contains("**Title:** API Outage\n\n**Description:** Elevated 500s\n\n**Severity:** Critical Incident\n\n**Current State:** Investigating"));

        assert_eq!(reqs[1].feature, AI_INCIDENT_PUBLIC_NOTE_FEATURE);
        assert_eq!(reqs[1].max_tokens, Some(4096));
        assert_eq!(reqs[1].temperature, Some(0.2));

        assert_eq!(reqs[2].feature, AI_INCIDENT_INTERNAL_NOTE_FEATURE);
        assert_eq!(reqs[2].max_tokens, Some(4096));

        assert_eq!(reqs[3].feature, AI_INCIDENT_CALL_SUMMARY_FEATURE);
        assert_eq!(reqs[3].max_tokens, Some(4096));
        assert_eq!(reqs[3].temperature, Some(0.1));
        assert_eq!(reqs[3].incident_id, Some(Uuid::parse_str(INC_1)?));
    }

    // 4. start_code_task: seed action item + code repository in PG.
    let item_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "IncidentPostmortemActionItem" ("_id", "projectId", "incidentId", "title", "description", "status", "version", "createdAt", "updatedAt")
           VALUES ('{item_id}', '{PROJ}', '{INC_1}', 'Add connection pool timeout', 'Cap idle conns at 50', 'Open', 1, now(), now());
           INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "version", "createdAt", "updatedAt")
           VALUES ('{repo_id}', '{PROJ}', 'Backend', 'backend-1', 'GitHub', 'acme', 'backend', 1, now(), now());"#
    )))
    .execute(&pool)
    .await?;

    // Disabled AI project is refused before touching DB.
    *llm.ai_enabled.lock() = false;
    let disabled_err = provider
        .start_code_task(
            PROJ,
            &item_id.to_string(),
            "PullRequest",
            &repo_id.to_string(),
            None,
        )
        .await;
    assert!(matches!(disabled_err, Err(DomainError::BadData(_))));
    *llm.ai_enabled.lock() = true;

    // Missing repo -> 404.
    let missing_repo = provider
        .start_code_task(
            PROJ,
            &item_id.to_string(),
            "PullRequest",
            &Uuid::new_v4().to_string(),
            None,
        )
        .await;
    assert!(matches!(missing_repo, Err(DomainError::NotFound(_))));

    // Happy path: inserts queued CodeFix AIRun and links IncidentPostmortemActionItem.codeTaskId.
    let task_id_str = provider
        .start_code_task(
            PROJ,
            &item_id.to_string(),
            "PullRequest",
            &repo_id.to_string(),
            Some("Include unit tests"),
        )
        .await?;
    let task_uuid = Uuid::parse_str(&task_id_str)?;

    let run_row = sqlx::query(
        r#"SELECT "runType", "status", "codeFixTaskType", "codeRepositoryId", "triggeredByIncidentId", "taskContext"
           FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(task_uuid)
    .fetch_one(&pool)
    .await?;
    assert_eq!(run_row.try_get::<String, _>("runType")?, "CodeFix");
    assert_eq!(run_row.try_get::<String, _>("status")?, "Queued");
    assert_eq!(
        run_row
            .try_get::<Option<String>, _>("codeFixTaskType")?
            .as_deref(),
        Some("PullRequest")
    );
    assert_eq!(
        run_row.try_get::<Option<Uuid>, _>("codeRepositoryId")?,
        Some(repo_id)
    );
    assert_eq!(
        run_row.try_get::<Option<Uuid>, _>("triggeredByIncidentId")?,
        Some(Uuid::parse_str(INC_1)?)
    );
    let ctx: Value = run_row.try_get("taskContext")?;
    assert_eq!(ctx["instructions"], "Include unit tests");

    let linked_task: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "codeTaskId" FROM "IncidentPostmortemActionItem" WHERE "_id" = $1"#,
    )
    .bind(item_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(linked_task, Some(task_uuid));

    // Starting a second task while the first is still Queued -> Conflict.
    let dup = provider
        .start_code_task(
            PROJ,
            &item_id.to_string(),
            "PullRequest",
            &repo_id.to_string(),
            None,
        )
        .await;
    assert!(matches!(dup, Err(DomainError::Conflict(_))), "{dup:?}");

    Ok(())
}

// ============================================================================
// 7. ServerProducts integration over live GlobalConfig.serverProducts
// ============================================================================

async fn set_server_products_off(
    pool: &PgPool,
    sp: &ServerProducts,
    off: &[&str],
) -> Result<(), sqlx::Error> {
    let val = json!({ "off": off });
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "GlobalConfig" ("_id", "serverProducts", "version", "createdAt", "updatedAt")
           VALUES ('{GLOBAL_CONFIG_ID}', $1, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET "serverProducts" = EXCLUDED."serverProducts""#
    )))
    .bind(val)
    .execute(pool)
    .await?;
    sp.forget();
    Ok(())
}

async fn send_req(
    router: &Router,
    uri: &str,
    token: Option<&str>,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .header(HEADER_PROJECT_ID, PROJ);
    if let Some(tok) = token {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    let req = builder.body(Body::from(body.to_string()))?;
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    Ok((status, json))
}

#[tokio::test]
async fn server_products_enforces_incidents_alerts_and_oncall_write_routes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_db().await?);
    seed_base_project(&pool).await?;

    let auth = Arc::new(InMemoryAuthResolver::new("server-products-jwt-secret"));
    auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let owner_perms = UserTenantAccessPermission {
        permissions: vec![UserPermission::allow("ProjectOwner")],
        is_sso_sign_in_awaited: false,
    };
    auth.set_user_tenant_permissions(ADA, PROJ, owner_perms, vec![TEAM_1.to_string()]);
    auth.set_user_global_permissions(
        ADA,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    let token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: ADA.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;

    let incidents_store = Arc::new(PgIncidentsStore::new(pool.clone()));
    let oncall_store = Arc::new(PgOnCallStore::new(pool.clone(), "test-secret", None));
    let clock = Arc::new(ManualClock::new(Utc::now()));
    let state = IncidentsDomainState::new(
        auth,
        incidents_store.clone(),
        oncall_store.clone(),
        Arc::new(ou_domain_incidents::state::ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(
            ou_domain_incidents::state::RecordingNotificationDispatcher::paging_through(
                oncall_store.clone(),
            ),
        ),
        "test-secret",
        clock,
        IncidentsSharedParts::in_process(),
    );

    let sp = ServerProducts::new(pg_service(&pool), "", false);
    state.set_server_products(sp.clone());
    let router = build_router(Arc::clone(&state));

    // Seed records for On-Call routes & Incidents/Alerts.
    incidents_store
        .upsert_project(ProjectRecord::new(PROJ, "Acme Corp"))
        .await?;
    incidents_store
        .upsert_state(
            StateTimelineRecordKind::Incident,
            StateDefinition {
                id: INC_STATE.to_string(),
                project_id: PROJ.to_string(),
                name: "Investigating".to_string(),
                order: Some(1),
                is_created_state: true,
                is_acknowledged_state: false,
                is_resolved_state: false,
            },
        )
        .await?;
    incidents_store
        .upsert_incident(IncidentRecord {
            id: INC_1.to_string(),
            project_id: PROJ.to_string(),
            title: "API Outage".to_string(),
            description: "500s".to_string(),
            current_incident_state_id: INC_STATE.to_string(),
            incident_severity_id: Some(INC_SEV.to_string()),
            incident_number: 1,
            incident_number_with_prefix: "INC-1".to_string(),
            declared_at: Some(Utc::now()),
            created_at: Utc::now(),
            root_cause: None,
            postmortem_note: String::new(),
            postmortem_attachment_ids: Vec::new(),
            monitor_ids: Vec::new(),
            label_ids: Vec::new(),
            service_ids: Vec::new(),
            status_page_ids: Vec::new(),
            status_pages_notified_on_creation: Vec::new(),
            privacy: PrivacyScope::default(),
            is_visible_on_status_page: true,
        })
        .await?;
    incidents_store
        .upsert_alert(AlertRecord {
            id: ALERT_1.to_string(),
            project_id: PROJ.to_string(),
            title: "High Latency".to_string(),
            description: "p99 > 2s".to_string(),
            current_alert_state_id: ALERT_STATE.to_string(),
            alert_severity_id: Some(ALERT_SEV.to_string()),
            alert_number: 1,
            alert_number_with_prefix: "ALT-1".to_string(),
            created_at: Utc::now(),
            monitor_id: None,
            label_ids: Vec::new(),
            service_ids: Vec::new(),
            affected_resource_id: None,
            series_fingerprint: None,
            privacy: PrivacyScope::default(),
        })
        .await?;
    incidents_store
        .upsert_action_item(PostmortemActionItemRecord {
            id: Uuid::new_v4().to_string(),
            project_id: PROJ.to_string(),
            incident_id: INC_1.to_string(),
            title: "Fix".to_string(),
            due_date: None,
            is_completed: false,
        })
        .await?;

    let policy_id = Uuid::new_v4().to_string();
    let override_id = Uuid::new_v4().to_string();
    let cal_id = Uuid::new_v4().to_string();
    let exec_id = Uuid::new_v4().to_string();
    oncall_store
        .upsert_policy(OnCallPolicyRecord {
            id: policy_id.clone(),
            project_id: PROJ.to_string(),
            name: "Primary".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    oncall_store
        .upsert_override(StoredUserOverride {
            id: override_id.clone(),
            project_id: PROJ.to_string(),
            record: ou_domain_incidents::schedule_math::UserOverrideRecord {
                override_user_id: ADA.to_string(),
                route_alerts_to_user_id: Some(GRACE.to_string()),
                starts_at: Utc::now() - Duration::hours(1),
                ends_at: Utc::now() + Duration::hours(2),
                on_call_duty_policy_id: Some(policy_id.clone()),
            },
        })
        .await?;
    oncall_store
        .upsert_holiday_calendar(HolidayCalendarRecord {
            id: cal_id.clone(),
            project_id: PROJ.to_string(),
            name: "US".to_string(),
            calendar_url: Some("https://calendar.example.com/us.ics".to_string()),
            calendar_host: Some("calendar.example.com".to_string()),
            holidays: Vec::new(),
            last_read_at: None,
            last_read_attempt_at: None,
            last_read_error: None,
            last_read_http_status: None,
            next_read_at: None,
        })
        .await?;
    oncall_store
        .upsert_execution_log(ExecutionLogRecord {
            id: exec_id.clone(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: policy_id.clone(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INC_1.to_string(),
            trigger_title: "API Outage".to_string(),
            status: OnCallDutyPolicyStatus::Executing,
            status_message: "Executing".to_string(),
            last_executed_escalation_rule_order: 1,
            last_executed_escalation_rule_id: None,
            last_escalation_rule_executed_at: Some(Utc::now()),
            execute_next_escalation_rule_in_minutes: 0,
            executed_policy_repeats: 0,
            user_notification_event_count: 1,
            wait_until: None,
            acknowledged_by_user_id: None,
            acknowledged_at: None,
            created_at: Utc::now(),
            passed_on_user_ids: Vec::new(),
            is_test_page: false,
            test_page_record_kind: None,
            test_page_severity_id: None,
            started_by_user_id: Some(ADA.to_string()),
            walks_escalation: false,
            is_observer_page: false,
            triggered_by_workflow_id: None,
            triggered_by_workflow_name: None,
        })
        .await?;
    oncall_store
        .add_execution_log_timeline(ExecutionLogTimelineRecord {
            id: Uuid::new_v4().to_string(),
            execution_log_id: exec_id.clone(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: policy_id.clone(),
            escalation_rule_id: None,
            escalation_rule_order: Some(1),
            alerted_user_id: Some(ADA.to_string()),
            team_id: None,
            schedule_id: None,
            overrided_by_user_id: None,
            status: "Executing".to_string(),
            status_message: "Paging".to_string(),
            is_skipped: false,
            created_at: Utc::now(),
        })
        .await?;
    oncall_store
        .upsert_user_on_call_log(UserOnCallLogRecord {
            id: Uuid::new_v4().to_string(),
            project_id: PROJ.to_string(),
            user_id: ADA.to_string(),
            execution_log_id: exec_id.clone(),
            escalation_rule_id: None,
            record_kind: TriggeredRecordKind::Incident,
            record_id: INC_1.to_string(),
            status: UserNotificationExecutionStatus::Executing,
            merged_into_user_on_call_log_id: None,
            status_message: Some("Paging".to_string()),
            seen_at: None,
            acknowledged_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .await?;
    oncall_store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: ADA.to_string(),
            project_id: PROJ.to_string(),
            user_name: "Ada Lovelace".to_string(),
            user_email: "ada@example.com".to_string(),
            user_profile_picture_id: None,
            timezone: Some("UTC".to_string()),
            methods: vec![ReadinessMethodRecord {
                method_id: Uuid::new_v4().to_string(),
                method_type: "Push".to_string(),
                masked_identifier: "Phone ••••".to_string(),
                is_verified: true,
                is_added_by_admin: false,
                is_usable_unverified: false,
                is_undelivered: false,
            }],
            coverage: Vec::new(),
            team_ids: vec![TEAM_1.to_string()],
            last_setup_reminder_sent_at: None,
        })
        .await?;

    // 1. Toggle "incidents" off -> incident write route returns 403 Forbidden.
    set_server_products_off(&pool, &sp, &["incidents"]).await?;
    let (status, body) = send_req(
        &router,
        &format!("/incident/generate-postmortem-from-ai/{INC_1}"),
        Some(&token),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Incidents is switched off on this server"),
        "{body}"
    );

    // 2. Toggle "alerts" off -> alert write route returns 403 Forbidden, while incident works again!
    set_server_products_off(&pool, &sp, &["alerts"]).await?;
    let (status, body) = send_req(
        &router,
        &format!("/incident/generate-postmortem-from-ai/{INC_1}"),
        Some(&token),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send_req(
        &router,
        &format!("/alert/generate-note-from-ai/{ALERT_1}"),
        Some(&token),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Alerts is switched off on this server"),
        "{body}"
    );

    // 3. Toggle "on-call" off -> ALL 9 newly wired On-Call write routes return 403 Forbidden,
    //    while anonymous callers STILL receive 401 Not Authenticated first!
    set_server_products_off(&pool, &sp, &["on-call"]).await?;
    let oncall_routes = [
        (
            "/on-call-duty-policy-user-override/add-access".to_string(),
            json!({}),
        ),
        (
            format!("/on-call-duty-policy-user-override/{override_id}/end-now"),
            json!({}),
        ),
        (format!("/on-call-page/pass-on/incident/{INC_1}"), json!({})),
        (
            format!("/on-call-page/acknowledge/incident/{INC_1}"),
            json!({}),
        ),
        (format!("/on-call-page/seen/incident/{INC_1}"), json!({})),
        (
            "/on-call-readiness/send-setup-reminder".to_string(),
            json!({ "userId": ADA }),
        ),
        (
            "/on-call-test-page/page-person".to_string(),
            json!({ "userId": ADA }),
        ),
        (
            "/on-call-test-page/page-policy".to_string(),
            json!({ "onCallDutyPolicyId": policy_id }),
        ),
        (format!("/holiday-calendar/{cal_id}/read-now"), json!({})),
    ];

    for (uri, payload) in &oncall_routes {
        // Anonymous must still get 401 before product switch check.
        let (anon_status, _) = send_req(&router, uri, None, payload.clone()).await?;
        assert_eq!(
            anon_status,
            StatusCode::UNAUTHORIZED,
            "anonymous on {uri} must get 401"
        );

        // Authenticated gets 403 Forbidden with Node's exact message.
        let (status, body) = send_req(&router, uri, Some(&token), payload.clone()).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap_or_default()
                .contains("On-Call is switched off on this server"),
            "{uri}: {body}"
        );
    }

    // 4. Switch everything back on -> alert & on-call routes work again!
    set_server_products_off(&pool, &sp, &[]).await?;
    let (status, body) = send_req(
        &router,
        &format!("/alert/generate-note-from-ai/{ALERT_1}"),
        Some(&token),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send_req(
        &router,
        "/on-call-duty-policy-user-override/add-access",
        Some(&token),
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    Ok(())
}

#[tokio::test]
async fn pg_transcript_provider_fetches_zoom_and_handles_missing_credentials() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_db().await?);
    seed_base_project(&pool).await?;

    let enc_secret = "transcript-provider-test-secret";
    let call_id = Uuid::new_v4().to_string();
    let conn_id = Uuid::new_v4().to_string();

    // Start local mock Zoom API returning a VTT transcript file.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let base = format!("http://{addr}");
    let vtt_url = format!("{base}/download/transcript.vtt");
    let vtt_url_clone = vtt_url.clone();
    let mock_app = Router::new()
        .route(
            "/meetings/zoom-mtg-42/recordings",
            get(move || {
                let dl = vtt_url_clone.clone();
                async move {
                    axum::Json(json!({
                        "recording_files": [
                            {
                                "recording_type": "audio_transcript",
                                "file_type": "TRANSCRIPT",
                                "download_url": dl,
                            }
                        ]
                    }))
                }
            }),
        )
        .route(
            "/download/transcript.vtt",
            get(|| async {
                "WEBVTT\n\n00:00:01.000 --> 00:00:04.000\nAda: DB failover complete.\n"
            }),
        );
    let _server = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let encrypted_secrets = ou_crypto::encrypt(
        &json!({
            "accessToken": "zoom-token-123",
            "grantedScope": "cloud_recording:read:list_recording_files"
        })
        .to_string(),
        enc_secret,
    );
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection"
           ("_id", "version", "projectId", "name", "provider", "secrets")
           VALUES ($1::uuid, 1, $2::uuid, 'Zoom Prod', 'Zoom', $3)"#,
    )
    .bind(&conn_id)
    .bind(PROJ)
    .bind(&encrypted_secrets)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentVideoCall"
           ("_id", "version", "projectId", "incidentId", "provider", "videoCallConnectionId", "title", "joinUrl", "externalMeetingId")
           VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'Zoom', $4::uuid, 'Bridge', 'https://zoom.us/j/42', 'zoom-mtg-42')"#,
    )
    .bind(&call_id)
    .bind(PROJ)
    .bind(INC_1)
    .bind(&conn_id)
    .execute(&pool)
    .await?;

    let policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
        ..SsrfPolicy::default()
    };
    let provider = PgTranscriptProvider::new(pool.clone(), enc_secret, None)
        .with_zoom_base_url(&base)
        .with_ssrf_policy(policy);

    let call = IncidentVideoCallRecord {
        id: call_id.clone(),
        project_id: PROJ.to_string(),
        incident_id: INC_1.to_string(),
        provider: "Zoom".to_string(),
        title: "Bridge".to_string(),
        transcript: None,
        transcript_source: None,
        call_summary_status: CallSummaryStatus::NotStarted,
        call_summary: None,
        call_summary_text: None,
        suggested_root_cause: None,
        root_cause_suggestion_status: None,
        root_cause_suggestion_reviewed_at: None,
        root_cause_suggestion_reviewed_by_user_id: None,
        posted_channel_names: Vec::new(),
        undeletable_channel_names: Vec::new(),
    };

    // 1. Live fetch returns Found VTT from Zoom mock server.
    let result = provider.fetch_from_provider(PROJ, &call).await?;
    assert_eq!(
        result,
        ProviderTranscriptResult::Found {
            text: "WEBVTT\n\n00:00:01.000 --> 00:00:04.000\nAda: DB failover complete.\n"
                .to_string(),
            format: "vtt".to_string(),
        }
    );

    // 2. Missing meeting row returns Unavailable (NotSupported).
    let missing_call = IncidentVideoCallRecord {
        id: Uuid::new_v4().to_string(),
        ..call
    };
    let missing = provider.fetch_from_provider(PROJ, &missing_call).await?;
    assert!(matches!(
        missing,
        ProviderTranscriptResult::Unavailable { ref reason, .. } if reason == "NotSupported"
    ));

    Ok(())
}

#[tokio::test]
async fn live_postgres_pager_delayed_rules_claims_fallback_and_stuck_timelines() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_db().await?);
    seed_base_project(&pool).await?;

    // Ensure ADA is a confirmed TeamMember in PROJ (required by pager's membership gate).
    let team_id = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{team_id}', '{PROJ}', 'Responders', 'responders-test', 1, now(), now());
           INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version", "createdAt", "updatedAt")
           VALUES ('{}', '{PROJ}', '{team_id}', '{ADA}', true, 1, now(), now());"#,
        Uuid::new_v4()
    )))
    .execute(&pool)
    .await?;

    let (mail_service, transports) = build_test_mail_service(&pool);
    let dispatcher = LiveNotificationDispatcher::new(
        pool.clone(),
        Some(Arc::clone(&mail_service)),
        Arc::new(InMemoryTwilioAccounts::new()),
        "pager-test-secret",
        None,
    );

    let user_email_id = Uuid::new_v4();
    let delayed_rule_id = Uuid::new_v4();
    let exec_id = Uuid::new_v4();
    let exec_tl_id = Uuid::new_v4();
    let uocl_id = Uuid::new_v4();
    let created_at = Utc::now();

    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "verificationCode", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ('{user_email_id}', '{PROJ}', '{ADA}', 'ada-delayed@example.com', '654321', true, 1, now(), now());
           INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType", "incidentSeverityId", "userEmailId", "notifyAfterMinutes", "repeatEveryMinutes", "isOptOut", "version", "createdAt", "updatedAt")
           VALUES ('{delayed_rule_id}', '{PROJ}', '{ADA}', 'When incident on-call policy is executed', '{INC_SEV}', '{user_email_id}', 5, 0, false, 1, now(), now());
           INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "version", "createdAt", "updatedAt")
           VALUES ('{exec_id}', '{PROJ}', '{INC_1}', 'Executing', 'Started', 'Incident Created', 1, now(), now());
           INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "projectId", "onCallDutyPolicyExecutionLogId", "userNotificationEventType", "status", "statusMessage", "version", "createdAt", "updatedAt")
           VALUES ('{exec_tl_id}', '{PROJ}', '{exec_id}', 'Incident Created', 'Executing', 'Paging', 1, now(), now());
           INSERT INTO "UserOnCallLog" ("_id", "projectId", "userId", "triggeredByIncidentId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage", "userNotificationEventType", "version", "createdAt", "updatedAt")
           VALUES ('{uocl_id}', '{PROJ}', '{ADA}', '{INC_1}', '{exec_id}', '{exec_tl_id}', 'Executing', 'Waiting', 'Incident Created', 1, '{ts}', '{ts}');"#,
        ts = created_at.to_rfc3339()
    )))
    .execute(&pool)
    .await?;

    let cache = ou_cache::LocalCacheBackend::new(128);
    let svc = pg_service(&pool);
    let never_passed = || false;

    // 1. At t+2m (before notifyAfterMinutes = 5): rule does NOT fire yet.
    let rep_early =
        ou_domain_incidents::policy_runs::user_on_call_pending::execute_pending_user_on_call_logs(
            ou_domain_incidents::policy_runs::user_on_call_pending::UserOnCallPendingDeps {
                pool: &pool,
                service: &svc,
                cache: &cache,
                dispatcher: &dispatcher,
            },
            created_at + chrono::Duration::minutes(2),
            &never_passed,
        )
        .await?;
    assert_eq!(rep_early.rules_dispatched, 0);
    assert_eq!(rep_early.completed, 0);
    assert_eq!(transports.sent.lock().len(), 0);

    // 2. At t+6m (past notifyAfterMinutes = 5): rule claims in executedNotificationRules,
    //    writes UserOnCallLogTimeline ('Sent') + EmailLog, sends AcknowledgeIncident.hbs email,
    //    and completes UserOnCallLog to 'Completed'.
    let rep_due =
        ou_domain_incidents::policy_runs::user_on_call_pending::execute_pending_user_on_call_logs(
            ou_domain_incidents::policy_runs::user_on_call_pending::UserOnCallPendingDeps {
                pool: &pool,
                service: &svc,
                cache: &cache,
                dispatcher: &dispatcher,
            },
            created_at + chrono::Duration::minutes(6),
            &never_passed,
        )
        .await?;
    assert_eq!(rep_due.rules_dispatched, 1);
    assert_eq!(rep_due.completed, 1);
    assert_eq!(transports.sent.lock().len(), 1);
    assert_eq!(transports.sent.lock()[0].to, "ada-delayed@example.com");

    let (uocl_status, claimed_json): (String, Option<Value>) = sqlx::query_as(
        r#"SELECT "status", "executedNotificationRules" FROM "UserOnCallLog" WHERE "_id" = $1"#,
    )
    .bind(uocl_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(uocl_status, "Completed");
    assert!(
        claimed_json
            .as_ref()
            .and_then(|v| v.get(delayed_rule_id.to_string()))
            .is_some(),
        "expected rule claim recorded in executedNotificationRules: {claimed_json:?}"
    );

    let tl_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserOnCallLogTimeline"
           WHERE "userNotificationLogId" = $1 AND "status" = 'Sent'"#,
    )
    .bind(uocl_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(tl_count, 1);

    let email_log_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "EmailLog"
           WHERE "projectId" = $1 AND "userOnCallLogTimelineId" IS NOT NULL"#,
    )
    .bind(Uuid::parse_str(PROJ)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(email_log_count, 1);

    // 3. Running again does NOT double-send.
    let rep_again =
        ou_domain_incidents::policy_runs::user_on_call_pending::execute_pending_user_on_call_logs(
            ou_domain_incidents::policy_runs::user_on_call_pending::UserOnCallPendingDeps {
                pool: &pool,
                service: &svc,
                cache: &cache,
                dispatcher: &dispatcher,
            },
            created_at + chrono::Duration::minutes(7),
            &never_passed,
        )
        .await?;
    assert_eq!(rep_again.rules_dispatched, 0);
    assert_eq!(transports.sent.lock().len(), 1);

    // 4. Stuck 'Sending' timeline >15m settles with STUCK_NOTIFICATION_STATUS_MESSAGE and version 2.
    let stuck_tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline" (
               "_id", "projectId", "userId", "userNotificationLogId",
               "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
               "userNotificationEventType", "status", "statusMessage", "version", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, $5, $6, 'Incident Created', 'Sending', 'Sending email...', 1, $7, $7)"#,
    )
    .bind(stuck_tl_id)
    .bind(Uuid::parse_str(PROJ)?)
    .bind(Uuid::parse_str(ADA)?)
    .bind(uocl_id)
    .bind(exec_id)
    .bind(exec_tl_id)
    .bind(Utc::now() - chrono::Duration::minutes(20))
    .execute(&pool)
    .await?;

    let settled =
        ou_domain_incidents::policy_runs::user_on_call_pending::run_stuck_notification_check(
            &svc,
            &pool,
            Utc::now(),
        )
        .await?;
    assert_eq!(settled.within_the_look_back.settled, 1);
    assert_eq!(settled.before_the_look_back.settled, 0);
    let (st, msg, ver): (String, String, i32) = sqlx::query_as(
        r#"SELECT "status", "statusMessage", "version" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
    )
    .bind(stuck_tl_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(st, "Error");
    assert_eq!(
        msg,
        ou_notifications::email_store::STUCK_NOTIFICATION_STATUS_MESSAGE
    );
    assert_eq!(ver, 2);

    Ok(())
}

// ============================================================================
// #14933: on a server that set no ENCRYPTION_SECRET, Node read and wrote every secret it keeps
// encrypted with its own key, as the API here does. The worker's page reads a person's webhook
// and a custom channel saved so, and sends them to the private address the server allows.
// ============================================================================

#[tokio::test]
async fn the_worker_s_page_reaches_a_webhook_and_a_channel_the_api_saved_with_no_secret_set(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_db().await?);
    seed_base_project(&pool).await?;

    // The receivers, on this machine: the path of each post they are sent.
    let posted: Arc<Mutex<Vec<String>>> = Arc::default();
    let receiver = {
        let posted = Arc::clone(&posted);
        let app = Router::new().fallback(move |request: Request<Body>| {
            let posted = Arc::clone(&posted);
            async move {
                posted.lock().push(request.uri().path().to_string());
                StatusCode::OK
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        address
    };

    // Saved through the service, as the API saves them on a server with no ENCRYPTION_SECRET.
    let api = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: DEFAULT_ENCRYPTION_SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    );
    let root = InteractionProps::root();
    for (table, row) in [
        (
            "UserWebhook",
            json!({
                "projectId": PROJ,
                "userId": ADA,
                "name": "Phone bridge",
                "webhookUrl": format!("{receiver}/person/secret-path"),
                "secret": "signing-secret",
            }),
        ),
        (
            "CustomNotificationChannel",
            json!({
                "name": "Pager bridge",
                "transport": "http",
                "webhookUrl": format!("{receiver}/channel/secret-path"),
                "secret": "channel-secret",
                "isEnabled": true,
            }),
        ),
    ] {
        let table = ou_db_pg::find_table(table).ok_or("table")?;
        let row = row.as_object().cloned().ok_or("row")?;
        api.create(table, row, &root, Vec::new()).await?;
    }
    let (webhook, webhook_address): (Uuid, String) =
        sqlx::query_as(r#"SELECT "_id", "webhookUrl" FROM "UserWebhook""#)
            .fetch_one(&pool)
            .await?;
    let (channel, channel_address): (Uuid, String) =
        sqlx::query_as(r#"SELECT "_id", "webhookUrl" FROM "CustomNotificationChannel""#)
            .fetch_one(&pool)
            .await?;
    for address in [&webhook_address, &channel_address] {
        assert!(
            address.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX),
            "{address}"
        );
    }

    // Ada pages her webhook and the channel the moment a policy reaches her.
    let (exec_id, exec_tl_id, uocl_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType", "incidentSeverityId", "userWebhookId", "notifyAfterMinutes", "isOptOut", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{ADA}', 'When incident on-call policy is executed', '{INC_SEV}', '{webhook}', 0, false, 1, now(), now());
           INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType", "incidentSeverityId", "customNotificationChannelId", "notifyAfterMinutes", "isOptOut", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{ADA}', 'When incident on-call policy is executed', '{INC_SEV}', '{channel}', 0, false, 1, now(), now());
           INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "version", "createdAt", "updatedAt")
           VALUES ('{exec_id}', '{PROJ}', '{INC_1}', 'Executing', 'Started', 'Incident Created', 1, now(), now());
           INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "projectId", "onCallDutyPolicyExecutionLogId", "userNotificationEventType", "status", "statusMessage", "version", "createdAt", "updatedAt")
           VALUES ('{exec_tl_id}', '{PROJ}', '{exec_id}', 'Incident Created', 'Executing', 'Paging', 1, now(), now());
           INSERT INTO "UserOnCallLog" ("_id", "projectId", "userId", "triggeredByIncidentId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage", "userNotificationEventType", "version", "createdAt", "updatedAt")
           VALUES ('{uocl_id}', '{PROJ}', '{ADA}', '{INC_1}', '{exec_id}', '{exec_tl_id}', 'Executing', 'Waiting', 'Incident Created', 1, now(), now());"#,
    )))
    .execute(&pool)
    .await?;

    // The worker's job, on a server that set no ENCRYPTION_SECRET, allows this machine's
    // address to its webhooks, and whose license covers custom channels.
    let deps = ExecutorDeps::new(
        pool.clone(),
        pg_service(&pool),
        Arc::new(LocalCacheBackend::new(64)),
    )
    .with_env(EnvSource::from_pairs([(
        "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST",
        "127.0.0.1",
    )]))
    .with_enterprise_features(Arc::new(EveryFeature));
    run_pending_pages(&deps).await?;

    let mut paths = posted.lock().clone();
    paths.sort();
    assert_eq!(paths, ["/channel/secret-path", "/person/secret-path"]);
    Ok(())
}

/// A server whose license covers every Enterprise feature.
#[derive(Debug)]
struct EveryFeature;

impl EnterpriseFeatures for EveryFeature {
    fn is_feature_active(&self, _feature: &str) -> bool {
        true
    }
}

/// Runs `UserOnCallLog:ExecutePendingExecutions` once, as a worker runs it with `deps`.
async fn run_pending_pages(deps: &ExecutorDeps) -> TestResult {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_incidents::policy_runs::register_executors(&mut registry, deps);
    let spec =
        find_job_spec(USER_ON_CALL_EXECUTE_PENDING, false).ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(
        USER_ON_CALL_EXECUTE_PENDING,
        spec.queue,
        json!({}),
        JobDeadline::none(),
    );
    registry.resolve(spec).execute(spec, &ctx).await?;
    Ok(())
}

/// A service on this machine that answers every post with 200: its address, and the path of
/// each post it is sent.
async fn page_receiver() -> Result<(String, Arc<Mutex<Vec<String>>>), std::io::Error> {
    let posted: Arc<Mutex<Vec<String>>> = Arc::default();
    let app = {
        let posted = Arc::clone(&posted);
        Router::new().fallback(move |request: Request<Body>| {
            let posted = Arc::clone(&posted);
            async move {
                posted.lock().push(request.uri().path().to_string());
                StatusCode::OK
            }
        })
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((address, posted))
}

// ============================================================================
// #15174: custom channels are an Enterprise feature. While it is not active - on the Community
// Edition, or under a license that leaves it out - a page to a custom channel is not sent: its
// notification says why, in Node's words, as Node's `CustomNotificationChannelDeliveryService`
// wrote it. The person's own webhook still gets the page, and a custom channel that pages
// everyone is no fallback then.
// ============================================================================

#[tokio::test]
async fn the_worker_s_page_to_a_custom_channel_is_not_sent_while_custom_channels_are_not_active(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_db().await?);
    seed_base_project(&pool).await?;
    let (receiver, posted) = page_receiver().await?;
    let (webhook, channel) = (Uuid::new_v4(), Uuid::new_v4());
    let (exec_id, exec_tl_id, uocl_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserWebhook" ("_id", "projectId", "userId", "name", "webhookUrl", "version", "createdAt", "updatedAt")
           VALUES ('{webhook}', '{PROJ}', '{ADA}', 'Phone bridge', '{receiver}/person', 1, now(), now());
           INSERT INTO "CustomNotificationChannel" ("_id", "name", "secret", "webhookUrl", "isEnabled", "pageEveryoneByDefault", "version", "createdAt", "updatedAt")
           VALUES ('{channel}', 'Company app', 'channel-secret', '{receiver}/channel', true, true, 1, now(), now());
           INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType", "incidentSeverityId", "userWebhookId", "notifyAfterMinutes", "isOptOut", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{ADA}', 'When incident on-call policy is executed', '{INC_SEV}', '{webhook}', 0, false, 1, now(), now());
           INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType", "incidentSeverityId", "customNotificationChannelId", "notifyAfterMinutes", "isOptOut", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{ADA}', 'When incident on-call policy is executed', '{INC_SEV}', '{channel}', 0, false, 1, now(), now());
           INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "version", "createdAt", "updatedAt")
           VALUES ('{exec_id}', '{PROJ}', '{INC_1}', 'Executing', 'Started', 'Incident Created', 1, now(), now());
           INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "projectId", "onCallDutyPolicyExecutionLogId", "userNotificationEventType", "status", "statusMessage", "version", "createdAt", "updatedAt")
           VALUES ('{exec_tl_id}', '{PROJ}', '{exec_id}', 'Incident Created', 'Executing', 'Paging', 1, now(), now());
           INSERT INTO "UserOnCallLog" ("_id", "projectId", "userId", "triggeredByIncidentId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage", "userNotificationEventType", "version", "createdAt", "updatedAt")
           VALUES ('{uocl_id}', '{PROJ}', '{ADA}', '{INC_1}', '{exec_id}', '{exec_tl_id}', 'Executing', 'Waiting', 'Incident Created', 1, now(), now());"#,
    )))
    .execute(&pool)
    .await?;

    // The worker's job on a Community Edition server: nothing says custom channels are active.
    let deps = ExecutorDeps::new(
        pool.clone(),
        pg_service(&pool),
        Arc::new(LocalCacheBackend::new(64)),
    )
    .with_env(EnvSource::from_pairs([(
        "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST",
        "127.0.0.1",
    )]));
    run_pending_pages(&deps).await?;

    // Only the person's webhook got the page.
    assert_eq!(*posted.lock(), ["/person"]);
    let (status, message): (String, String) = sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline"
           WHERE "customNotificationChannelId" = $1"#,
    )
    .bind(channel)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "Error");
    assert_eq!(message, CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE);
    let delivered: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "UserOnCallLogTimeline" WHERE "userWebhookId" = $1"#,
    )
    .bind(webhook)
    .fetch_one(&pool)
    .await?;
    assert_eq!(delivered, "Sent");
    // The project's webhook log holds the page that went, and nothing of the channel.
    let logged: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "WebhookLog" WHERE "projectId" = $1"#)
            .bind(Uuid::parse_str(PROJ)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(logged, 1);

    // Ada keeps no rule and no method of her own, and is paged again: the channel that pages
    // everyone is no fallback while custom channels are not active, and the page reaches
    // nobody.
    let page_again = format!(
        r#"UPDATE "UserOnCallLog" SET "status" = 'Executing', "executedNotificationRules" = NULL
           WHERE "_id" = '{uocl_id}';"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"DELETE FROM "UserNotificationRule" WHERE "userId" = '{ADA}';
           DELETE FROM "UserWebhook" WHERE "_id" = '{webhook}';
           {page_again}"#,
    )))
    .execute(&pool)
    .await?;
    run_pending_pages(&deps).await?;
    assert_eq!(*posted.lock(), ["/person"]);
    let fallback: (String, String) =
        sqlx::query_as(r#"SELECT "status", "statusMessage" FROM "UserOnCallLog" WHERE "_id" = $1"#)
            .bind(uocl_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        fallback,
        (
            "Error".to_string(),
            "No verified notification methods available for fallback.".to_string()
        )
    );

    // Once a license covers custom channels, the channel is her fallback.
    sqlx::raw_sql(sqlx::AssertSqlSafe(page_again))
        .execute(&pool)
        .await?;
    run_pending_pages(&deps.with_enterprise_features(Arc::new(EveryFeature))).await?;
    assert_eq!(*posted.lock(), ["/person", "/channel"]);
    Ok(())
}
