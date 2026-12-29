//! Wave 3 live PostgreSQL + mock-cache/service integration tests covering:
//! 1. `setup_health/facts/{senders_fleet.rs, mod.rs}` + `setup_health/{mod.rs, service.rs}`
//! 2. `record_on_call.rs` (direct policies, legacy & structured criteria rules, observers,
//!    working-hours + AI holds, archived policy, state changes, waiting run re-evaluation)
//! 3. `hooks/user_overrides.rs` + `oncall_api/mod.rs` (`add_access`, `end_override_now`,
//!    narrow labelled team grants, no-team caller, pending invitee covers, overlap formatting,
//!    full edit/delete/feed lifecycle)
//! 4. `domain_jobs.rs` (all 11 registered executors, IncidentEpisode & AlertEpisode auto-resolve /
//!    auto-ack / delay / flapping / inactive resolution, SLA breach & note reminders, recurring
//!    scheduled maintenance with full relation & owner copy)
//! 5. `custom_channel_actions.rs` (all actions, record kinds, token/link refusals, escalation,
//!    member-permissioned resolution)

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use http_body_util::BodyExt;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
    HEADER_PROJECT_ID,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::build_router;
use ou_domain_incidents::custom_channel_actions::{
    act as custom_channel_act, CustomChannelAction, CustomChannelActionResult,
    CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE, CUSTOM_CHANNEL_INVALID_LINK_MESSAGE,
    CUSTOM_CHANNEL_NOT_A_CHANNEL_PAGE_MESSAGE,
};
use ou_domain_incidents::escalation::TriggeredRecordKind;
use ou_domain_incidents::hooks::{
    register_model_hooks, IncidentsHookDeps, USER_OVERRIDE_TEAM_NO_TEAM_REFUSAL,
};
use ou_domain_incidents::paging_feed::{PagingFeed, PagingFeedDeps};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::record_on_call::{
    on_record_state_changed, reevaluate_waiting_runs_on_record_change_with_feed,
    schedule_on_call_policies_for_record_at, RecordStateChange,
};
use ou_domain_incidents::register_executors;
use ou_domain_incidents::setup_health::SetupHealthSettings;
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, IncidentsStore, ManualClock,
    ReferenceAiDraftProvider, ReferenceTranscriptProvider, UndeliveredNotificationDispatcher,
};
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::notices_on_their_way;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const ENC_SECRET: &str = "wave3-enc-secret-0123456789abcdef";
const SIGNING_KEY: &str = "wave3-jwt-signing-key-0123456789abcdef";

fn build_state_with_pg(
    pool: &PgPool,
    now: DateTime<Utc>,
    resolver: Arc<InMemoryAuthResolver>,
    service: Option<Arc<PgService>>,
    settings: SetupHealthSettings,
) -> Arc<IncidentsDomainState> {
    let incidents_store: Arc<dyn IncidentsStore> = Arc::new(PgIncidentsStore::new(pool.clone()));
    let mut oncall_store = PgOnCallStore::new(pool.clone(), ENC_SECRET, None);
    if let Some(service) = &service {
        let dashboard = DashboardUrl::new(true, "oneuptime.test");
        let feed = PagingFeed::new(pool.clone(), Arc::clone(service), dashboard);
        oncall_store = oncall_store.with_paging_feed(feed);
    }
    let state = IncidentsDomainState::new(
        resolver,
        incidents_store,
        Arc::new(oncall_store),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(UndeliveredNotificationDispatcher),
        ENC_SECRET,
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    let _ = state.set_token_signing_key(SIGNING_KEY);
    if let Some(svc) = service {
        state.set_record_service(svc);
    }
    state.setup_health.configure(settings);
    state
}

fn sign_in_user(
    resolver: &InMemoryAuthResolver,
    project_id: Uuid,
    user_id: Uuid,
    perms: Vec<UserPermission>,
) -> TestResult<String> {
    resolver.set_user_global_permissions(
        user_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: perms,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    Ok(token)
}

async fn http_call(
    router: &axum::Router,
    method: Method,
    uri: &str,
    project_id: Uuid,
    token: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(HEADER_PROJECT_ID, project_id.to_string())
        .header("authorization", format!("Bearer {token}"));
    let req_body = if let Some(json_body) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(serde_json::to_vec(&json_body)?)
    } else {
        Body::empty()
    };
    let resp = router.clone().oneshot(builder.body(req_body)?).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed))
}

async fn seed_user(pool: &PgPool, id: Uuid, name: &str, email: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "timezone", "clockFormat", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, 'America/New_York', '24-hour', NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(email)
    .bind(name)
    .bind(format!("u-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_project(pool: &PgPool, id: Uuid, name: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("p-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_incident_states(pool: &PgPool, project_id: Uuid) -> TestResult<(Uuid, Uuid, Uuid)> {
    let created = Uuid::new_v4();
    let acked = Uuid::new_v4();
    let resolved = Uuid::new_v4();
    for (id, name, order, is_c, is_a, is_r) in [
        (created, "Created", 1i32, true, false, false),
        (acked, "Acknowledged", 2i32, false, true, false),
        (resolved, "Resolved", 3i32, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "isArchived", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, '#ff0000', $5, $6, $7, $8, FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("is-{}", id.simple()))
        .bind(order)
        .bind(is_c)
        .bind(is_a)
        .bind(is_r)
        .execute(pool)
        .await?;
    }
    Ok((created, acked, resolved))
}

async fn seed_alert_states(pool: &PgPool, project_id: Uuid) -> TestResult<(Uuid, Uuid, Uuid)> {
    let created = Uuid::new_v4();
    let acked = Uuid::new_v4();
    let resolved = Uuid::new_v4();
    for (id, name, order, is_c, is_a, is_r) in [
        (created, "Triggered", 1i32, true, false, false),
        (acked, "Acknowledged", 2i32, false, true, false),
        (resolved, "Resolved", 3i32, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "isArchived", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, '#ff0000', $4, $5, $6, $7, FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(order)
        .bind(is_c)
        .bind(is_a)
        .bind(is_r)
        .execute(pool)
        .await?;
    }
    Ok((created, acked, resolved))
}

async fn seed_incident_severity(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    order: i32,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "isArchived", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, '#ff0000', $5, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("isev-{}", id.simple()))
    .bind(order)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_alert_severity(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    order: i32,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "isArchived", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, '#ff0000', $5, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("asev-{}", id.simple()))
    .bind(order)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_monitor_status(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    priority: i32,
    is_op: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isArchived", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, '#00aa00', $5, $6, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("ms-{}", id.simple()))
    .bind(priority)
    .bind(is_op)
    .execute(pool)
    .await?;
    Ok(id)
}

// ============================================================================
// Test 1: setup_health/facts/{senders_fleet.rs, mod.rs} + HTTP endpoints
// ============================================================================

#[tokio::test]
async fn setup_health_full_senders_domains_certs_workspaces_telemetry_and_fleet_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let project = Uuid::new_v4();
    let owner = Uuid::new_v4();
    let team = Uuid::new_v4();
    seed_project(&pool, project, "Health Co").await?;
    seed_user(&pool, owner, "Hannah Owner", "hannah@acme.test").await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Owners', 'owners', NOW(), NOW(), 1)"#,
    )
    .bind(team)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, 'ProjectOwner', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(team)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(team)
    .bind(owner)
    .execute(&pool)
    .await?;

    // 1. Failing Twilio configs (SMS only, Calls only, account + sms + call) & failing SMTP config
    let fail_iso = (now - Duration::hours(4)).to_rfc3339();
    let newer_iso = (now - Duration::hours(1)).to_rfc3339();
    for (name, used_for, health) in [
        (
            "Twilio SMS",
            "SMS only",
            json!({
                "account": { "failingSince": fail_iso, "lastFailedAt": newer_iso, "lastFailure": "Auth failed", "errorCode": 20003 },
                "sms": { "failingSince": newer_iso, "lastFailedAt": fail_iso, "lastFailure": "Old sms err", "errorCode": "30001" }
            }),
        ),
        (
            "Twilio Calls",
            "Calls only",
            json!({
                "account": { "failingSince": fail_iso, "lastFailedAt": newer_iso, "lastFailure": "Suspended" }
            }),
        ),
        (
            "Twilio Both",
            "SMS and Calls",
            json!({
                "sms": { "failingSince": fail_iso, "lastFailedAt": newer_iso, "lastFailure": "SMS err" },
                "call": { "failingSince": newer_iso, "lastFailedAt": newer_iso, "lastFailure": "Call err" }
            }),
        ),
        (
            "Twilio Call Only Part",
            "SMS and Calls",
            json!({
                "call": { "failingSince": fail_iso, "lastFailure": "No timestamp" }
            }),
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ProjectCallSMSConfig" ("_id", "projectId", "name", "slug", "providerType", "usedFor", "isProjectDefault", "isProjectDefaultForSms", "isProjectDefaultForCalls", "failingNoticeSentToOwners", "sendingHealth", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, 'Twilio', $5, FALSE, FALSE, FALSE, FALSE, $6, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("tw-{}", id.simple()))
        .bind(used_for)
        .bind(health)
        .execute(&pool)
        .await?;
    }

    let smtp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectSMTPConfig" ("_id", "projectId", "name", "slug", "transportType", "authType", "amazonSesAuthenticationType", "fromEmail", "fromName", "failingNoticeSentToOwners", "sendingHealth", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Project Mailer', $3, 'SMTP', 'Username and Password', 'Access Key', 'ops@acme.test', 'Ops', FALSE, $4, NOW(), NOW(), 1)"#,
    )
    .bind(smtp_id)
    .bind(project)
    .bind(format!("smtp-{}", smtp_id.simple()))
    .bind(json!({
        "email": {
            "failingSince": "2026-01-02T03:04:05.000Z",
            "lastFailedAt": "2026-01-02T03:04:05.000Z",
            "lastFailure": "535 Authentication failed",
            "errorCode": "EAUTH"
        }
    }))
    .execute(&pool)
    .await?;

    // 2. GlobalConfig with encrypted password & failing serverSendingHealth (self-hosted email path)
    let enc_pw = ou_crypto::encrypt("super-secret-smtp-pass", ENC_SECRET);
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName",
               "smtpUsername", "smtpPassword", "serverSendingHealth", "createdAt", "updatedAt", "version"
           ) VALUES ($1, 'Custom SMTP', 'smtp.acme.test', 587, 'no-reply@acme.test', 'OneUptime',
               'mailer', $2, $3, NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO UPDATE SET
               "emailServerType" = EXCLUDED."emailServerType",
               "smtpHost" = EXCLUDED."smtpHost",
               "smtpPort" = EXCLUDED."smtpPort",
               "smtpFromEmail" = EXCLUDED."smtpFromEmail",
               "smtpFromName" = EXCLUDED."smtpFromName",
               "smtpUsername" = EXCLUDED."smtpUsername",
               "smtpPassword" = EXCLUDED."smtpPassword",
               "serverSendingHealth" = EXCLUDED."serverSendingHealth""#,
    )
    .bind(Uuid::nil())
    .bind(&enc_pw)
    .bind(json!({
        "email": {
            "failingSince": fail_iso,
            "settingsFingerprint": "stale-fingerprint-that-wont-match"
        }
    }))
    .execute(&pool)
    .await?;

    // 3. StatusPage + Resource + Domain + Dashboard + DashboardDomain + Form + FormDomain + AcmeCertificate
    let domain_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Domain" ("_id", "projectId", "domain", "slug", "domainVerificationText", "isVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'acme.test', 'acme-test', 'verify-1', TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(domain_id)
    .bind(project)
    .execute(&pool)
    .await?;

    let sp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "isArchived", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Public Status', 'public-status', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(sp_id)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" ("_id", "projectId", "statusPageId", "displayName", "order", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, 'API', 1, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(sp_id)
    .execute(&pool)
    .await?;
    let stops_ms = (now + Duration::days(3)).timestamp_millis();
    let found_ms = (now - Duration::hours(2)).timestamp_millis();
    sqlx::query(
        r#"INSERT INTO "StatusPageDomain" ("_id", "projectId", "statusPageId", "domainId", "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified", "isCustomCertificate", "isSslOrdered", "isSslProvisioned", "certificateNotice", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, 'status', 'status.acme.test.', 'tok1', TRUE, FALSE, TRUE, TRUE, $4, NOW(), NOW(), 1),
                  (gen_random_uuid(), $1, $2, $3, 'status2', 'status2.acme.test', 'tok2', TRUE, FALSE, TRUE, TRUE, $5, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(sp_id)
    .bind(domain_id)
    .bind(json!({
        "state": "renewal-failing",
        "reason": "ACME HTTP-01 challenge failed",
        "stopsWorkingAt": stops_ms,
        "foundAt": found_ms
    }))
    .bind(json!({
        "state": "cname-removed",
        "reason": "CNAME record removed",
        "stopsWorkingAt": (now + Duration::days(5)).to_rfc3339(),
        "foundAt": (now - Duration::hours(1)).to_rfc3339()
    }))
    .execute(&pool)
    .await?;

    let dash_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Dashboard" ("_id", "projectId", "name", "slug", "dashboardViewConfig", "isArchived", "requireSsoForLogin", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Ops Dashboard', 'ops-dash', '{}'::jsonb, FALSE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(dash_id)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DashboardDomain" ("_id", "projectId", "dashboardId", "domainId", "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified", "isCustomCertificate", "isSslOrdered", "isSslProvisioned", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, 'dash', 'dash.acme.test', 'dtok', TRUE, FALSE, TRUE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(dash_id)
    .bind(domain_id)
    .execute(&pool)
    .await?;

    let form_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Form" ("_id", "projectId", "name", "targetType", "shareKey", "isEnabled", "requireSsoForLogin", "allowSignedInVisitorsToSeeAllRequests", "enableFollowUps", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Support Form', 'Incident', $3, TRUE, FALSE, FALSE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(form_id)
    .bind(project)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "FormDomain" ("_id", "projectId", "formId", "domainId", "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified", "isCustomCertificate", "isSslOrdered", "isSslProvisioned", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, 'form', 'form.acme.test', 'ftok', TRUE, FALSE, TRUE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(form_id)
    .bind(domain_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AcmeCertificate" ("_id", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), 'status.acme.test', 'CERT', 'KEY', NOW() - INTERVAL '80 days', NOW() + INTERVAL '5 days', NOW(), NOW(), 1)"#,
    )
    .execute(&pool)
    .await?;

    // 4. Workspaces (Slack broken + MicrosoftTeams ok) & broken WorkspaceNotificationRule
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "projectId", "workspaceProjectId", "workspaceType", "authToken", "miscData", "brokenSince", "brokenReason", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, 'T123', 'Slack', 'xoxb-1', '{}'::jsonb, NOW() - INTERVAL '2 days', 'token_revoked', NOW(), NOW(), 1),
                  (gen_random_uuid(), $1, 'MT1', 'MicrosoftTeams', 'tok-mt', '{}'::jsonb, NULL, NULL, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule" ("_id", "projectId", "name", "eventType", "workspaceType", "notificationRule", "brokenSince", "brokenReason", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, 'Broken Slack Rule', 'Incident', 'Slack', '{}'::jsonb, NOW() - INTERVAL '1 day', 'channel_not_found', NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;

    // 5. Telemetry milestone + ingestion keys + full fleet across ALL active products
    sqlx::query(
        r#"INSERT INTO "ProjectMilestone" ("_id", "projectId", "milestone", "reachedAt", "wasBackfilled", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, 'first_logs_received', NOW() - INTERVAL '1 day', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey" ("_id", "projectId", "name", "secretKey", "keyType", "allowedOrigins", "isEnabled", "expiresAt", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, 'Expiring Key', $2, 'Project', '[]'::jsonb, FALSE, NOW() + INTERVAL '3 days', NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    let mon_status = seed_monitor_status(&pool, project, "Operational", 1, true).await?;
    let host_id = Uuid::new_v4();
    let k8s_id = Uuid::new_v4();
    let docker_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier", "otelCollectorStatus", "agentVersion", "isArchived", "isAiInvestigationEnabled", "aiRemediationMode", "collectionMethod", "collectionSettingsVersion", "isCollectorConfigPinned", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'prod-host-1', 'prod-host-1', 'host-id-1', 'disconnected', '1.0.0', FALSE, FALSE, 'Off', 'Otel', 1, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(host_id)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "projectId", "name", "slug", "clusterIdentifier", "otelCollectorStatus", "agentVersion", "isArchived", "isAiInvestigationEnabled", "aiRemediationMode", "complianceSummaryDueAt", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'prod-k8s', 'prod-k8s', 'k8s-id-1', 'disconnected', '1.0.0', FALSE, FALSE, 'Off', NOW(), NOW(), NOW(), 1)"#,
    )
    .bind(k8s_id)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DockerHost" ("_id", "projectId", "name", "slug", "hostIdentifier", "otelCollectorStatus", "agentVersion", "isArchived", "isAiInvestigationEnabled", "aiRemediationMode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'prod-docker', 'prod-docker', 'docker-id-1', 'disconnected', '1.0.0', FALSE, FALSE, 'Off', NOW(), NOW(), 1)"#,
    )
    .bind(docker_id)
    .bind(project)
    .execute(&pool)
    .await?;

    // Host, Kubernetes, Docker monitors with monitorSteps watches -> exercises monitor_watches()
    for (mtype, step_key, id_field, res_id, ident) in [
        (
            "Host",
            "hostMonitor",
            "hostIdentifier",
            host_id,
            "host-id-1",
        ),
        (
            "Kubernetes",
            "kubernetesMonitor",
            "clusterIdentifier",
            k8s_id,
            "k8s-id-1",
        ),
        (
            "Docker",
            "dockerMonitor",
            "hostIdentifier",
            docker_id,
            "docker-id-1",
        ),
    ] {
        let mid = Uuid::new_v4();
        let steps = json!({
            "value": {
                "monitorStepsInstanceArray": [
                    { "value": { step_key: { "resourceId": res_id.to_string(), id_field: ident } } }
                ]
            }
        });
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident", "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "isArchived", "isOwnerNotifiedOfResourceCreation", "keepMonitoringDuringIncidents", "keepResponseContent", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, $6, $7, FALSE, FALSE, FALSE, FALSE, TRUE, FALSE, FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(mid)
        .bind(project)
        .bind(format!("Mon {mtype}"))
        .bind(format!("mon-{}", mid.simple()))
        .bind(mtype)
        .bind(mon_status)
        .bind(steps)
        .execute(&pool)
        .await?;
    }

    // Probes, Runners, Runbook, CodeRepository, NetworkDevice, CloudConnection, SecurityEventConnection, DataStore, DataBiConnection
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion", "connectionStatus", "reportedVersion", "lastAlive", "isGlobalProbe", "shouldAutoEnableProbeOnNewMonitors", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, 'Custom Probe', 'c-probe', 'pk-1', '1.0.0', 'disconnected', '0.9.0', NOW() - INTERVAL '2 days', FALSE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "projectId", "name", "slug", "key", "connectionStatus", "agentVersion", "isGlobalRunner", "isProjectDefault", "canRunAiCommands", "canRunCodeFixes", "canRunRunbooks", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, 'Project Runner', 'p-runner', 'rk-1', 'disconnected', '0.8.0', FALSE, FALSE, TRUE, TRUE, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, 'RB1', 'rb1', NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, 'Repo', 'repo', 'acme', 'app', 'GitHub', NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "slug", "hostname", "isArchived", "isPollingEnabled", "nextPollAt", "autoApplyVendorHealthTemplate", "collectEndpoints", "walkInterfaces", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, 'Core Switch', 'core-sw', '10.0.0.1', FALSE, TRUE, NOW(), FALSE, FALSE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets", "isEnabled", "lastError", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, 'AWS Prod', 'AWS', '{}'::jsonb, TRUE, 'AccessDenied', NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" ("_id", "projectId", "name", "provider", "secrets", "isEnabled", "alertingOnly", "pollIntervalInMinutes", "lastError", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, 'CrowdStrike', 'CrowdStrike', '{}'::jsonb, TRUE, FALSE, 5, 'Invalid API key', NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityEventDestination" ("projectId", "name", "provider", "secrets", "isEnabled", "lastError", "version")
           VALUES ($1, 'Splunk', 'splunk', '{}', TRUE, 'Splunk refused 1 event', 1),
                  ($1, 'Sentinel', 'microsoft-sentinel', '{}', FALSE, 'An old error', 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataStore" ("_id", "projectId", "name", "storeKey", "kind", "environment", "exposure", "sensitivity", "findingCount", "openIssueCount", "riskScore", "isAiData", "isArchived", "isContentScanEnabled", "isPublicByDesign", "isTableHealthEnabled", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, 'Warehouse', 'wh-1', 'Snowflake', 'Production', 'Internal', 'Internal', 0, 0, 0, FALSE, FALSE, FALSE, FALSE, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataBiConnection" ("_id", "projectId", "name", "tool", "isEnabled", "lastSyncError", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, 'Looker', 'Looker', TRUE, '401 Unauthorized', NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;

    // 6. Schedule attached to an on-call policy + dismissal row -> exercises read_schedules & read_dismissals
    let pol_id = Uuid::new_v4();
    let esc_id = Uuid::new_v4();
    let sched_id = Uuid::new_v4();
    let layer_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "isArchived", "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Primary', 'primary', FALSE, FALSE, 0, NOW(), NOW(), 1)"#,
    )
    .bind(pol_id)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "projectId", "onCallDutyPolicyId", "name", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'L1', 1, NOW(), NOW(), 1)"#,
    )
    .bind(esc_id)
    .bind(project)
    .bind(pol_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "coversOnlyActiveHours", "shiftConfigVersion", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Primary Sched', 'primary-sched', FALSE, 1, NOW(), NOW(), 1)"#,
    )
    .bind(sched_id)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule" ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(pol_id)
    .bind(esc_id)
    .bind(sched_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId", "onCallDutyPolicyScheduleId", "name", "order", "startsAt", "handOffTime", "rotation", "restrictionTimes", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'Layer 1', 1, NOW() - INTERVAL '7 days', NOW() - INTERVAL '7 days', '{"_type":"Recurring","value":{"intervalType":"Day","intervalCount":{"_type":"PositiveNumber","value":1}}}'::jsonb, '{"_type":"RestrictionTimes","value":{"restictionType":"None"}}'::jsonb, NOW(), NOW(), 1)"#,
    )
    .bind(layer_id)
    .bind(project)
    .bind(sched_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId", "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId", "userId", "order", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, $4, 1, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(sched_id)
    .bind(layer_id)
    .bind(owner)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RecommendationDismissal" ("_id", "projectId", "recommendationId", "recommendationType", "resourceType", "resourceId", "dismissalReason", "createdByUserId", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, 'project-twilio-failing', 'SetupHealth', 'ProjectCallSMSConfig', $2, 'Migrating provider', $3, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(smtp_id)
    .bind(owner)
    .execute(&pool)
    .await?;

    // Cache failed certificate order for dash.acme.test
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1_000));
    cache
        .set(
            "CustomDomainCertificateOrderFailure-dash.acme.test",
            json!({ "error": "DNS CAA rejected", "failedAt": now.to_rfc3339() }).to_string(),
            std::time::Duration::from_secs(300),
        )
        .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("setup-health-jwt-secret"));
    let owner_token = sign_in_user(
        &resolver,
        project,
        owner,
        vec![UserPermission::allow("ProjectOwner")],
    )?;

    let state = build_state_with_pg(
        &pool,
        now,
        Arc::clone(&resolver),
        None,
        SetupHealthSettings {
            is_billing_enabled: false,
            issues_free_custom_domain_certificates: true,
            app_version: Some("18.8.0".to_string()),
            env: EnvSource::from_pairs(Vec::<(String, String)>::new()),
            cache: Some(Arc::clone(&cache)),
            enterprise_features: None,
        },
    );
    let router = axum::Router::new().nest("/api", build_router(Arc::clone(&state)));

    let (status, body) = http_call(
        &router,
        Method::GET,
        "/api/setup-health?refresh=true",
        project,
        &owner_token,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "setup-health body: {body}");
    let findings = body["findings"]
        .as_array()
        .ok_or("missing findings array")?;
    assert!(
        !findings.is_empty(),
        "expected multiple setup-health findings across senders/domains/workspaces/fleet"
    );
    // Each sender of the project's own that fails, and what it does not send.
    let senders = findings.iter().filter_map(|finding| {
        let check = finding["check"].as_str()?;
        let is_a_sender =
            check == "project_twilio_config_failing" || check == "project_smtp_config_failing";
        is_a_sender.then_some((
            finding["values"]["config"].as_str()?,
            finding["reason"].as_str()?,
        ))
    });
    assert_eq!(
        senders.collect::<BTreeMap<_, _>>(),
        BTreeMap::from([
            ("Project Mailer", ""),
            ("Twilio Both", "sms_and_calls"),
            ("Twilio Call Only Part", "calls"),
            ("Twilio Calls", "calls"),
            ("Twilio SMS", "sms"),
        ])
    );

    // Hit /setup-health/summary & /setup-health/record (valid + invalid kind + invalid uuid)
    let (sum_status, sum_body) = http_call(
        &router,
        Method::GET,
        "/api/setup-health/summary",
        project,
        &owner_token,
        None,
    )
    .await?;
    assert_eq!(sum_status, StatusCode::OK);
    assert!(sum_body["counts"].is_object());
    let destinations: Vec<&str> = findings
        .iter()
        .filter(|finding| finding["check"] == "security_event_destination_failed")
        .filter_map(|finding| finding["sentence"].as_str())
        .collect();
    assert_eq!(
        destinations,
        ["SIEM destination Splunk does not get every security event."]
    );

    let (rec_status, _) = http_call(
        &router,
        Method::GET,
        &format!("/api/setup-health/record?kind=OnCallDutyPolicy&id={pol_id}&refresh=1"),
        project,
        &owner_token,
        None,
    )
    .await?;
    assert_eq!(rec_status, StatusCode::OK);

    let (bad_kind_status, _) = http_call(
        &router,
        Method::GET,
        &format!("/api/setup-health/record?kind=Bogus&id={pol_id}"),
        project,
        &owner_token,
        None,
    )
    .await?;
    assert_eq!(bad_kind_status, StatusCode::BAD_REQUEST);

    let (bad_id_status, _) = http_call(
        &router,
        Method::GET,
        "/api/setup-health/record?kind=OnCallDutyPolicy&id=not-a-uuid",
        project,
        &owner_token,
        None,
    )
    .await?;
    assert_eq!(bad_id_status, StatusCode::BAD_REQUEST);

    // Exercise GLOBAL_EMAIL_SERVER_TYPE env branches (Sendgrid, Amazon SES, Mailgun, Postmark, Resend)
    for (stype, extra) in [
        (
            "Sendgrid",
            vec![
                ("GLOBAL_EMAIL_SENDGRID_API_KEY", "sg-k"),
                ("GLOBAL_EMAIL_SENDGRID_FROM_EMAIL", "a@b.c"),
            ],
        ),
        (
            "Amazon SES",
            vec![
                ("GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID", "ak"),
                ("GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY", "sk"),
                ("GLOBAL_EMAIL_AMAZON_SES_REGION", "us-east-1"),
                ("GLOBAL_EMAIL_AMAZON_SES_FROM_EMAIL", "a@b.c"),
            ],
        ),
        (
            "Mailgun",
            vec![
                ("GLOBAL_EMAIL_MAILGUN_API_KEY", "mg"),
                ("GLOBAL_EMAIL_MAILGUN_DOMAIN", "mg.acme.test"),
                ("GLOBAL_EMAIL_MAILGUN_FROM_EMAIL", "a@b.c"),
            ],
        ),
        (
            "Postmark",
            vec![
                ("GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN", "pm"),
                ("GLOBAL_EMAIL_POSTMARK_FROM_EMAIL", "a@b.c"),
            ],
        ),
        (
            "Resend",
            vec![
                ("GLOBAL_EMAIL_RESEND_API_KEY", "rs"),
                ("GLOBAL_EMAIL_RESEND_FROM_EMAIL", "a@b.c"),
            ],
        ),
    ] {
        let mut pairs = vec![("GLOBAL_EMAIL_SERVER_TYPE".to_string(), stype.to_string())];
        for (k, v) in extra {
            pairs.push((k.to_string(), v.to_string()));
        }
        state.setup_health.configure(SetupHealthSettings {
            is_billing_enabled: false,
            issues_free_custom_domain_certificates: false,
            app_version: Some("18.8.0".to_string()),
            env: EnvSource::from_pairs(pairs),
            cache: None,
            enterprise_features: None,
        });
        let (st, _) = http_call(
            &router,
            Method::GET,
            "/api/setup-health?refresh=true",
            project,
            &owner_token,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "env email server type {stype}");
    }

    Ok(())
}

// ============================================================================
// Test 2: record_on_call.rs (all 4 kinds, legacy + criteria rules, holds, state changes, re-eval)
// ============================================================================

#[tokio::test]
async fn record_on_call_rules_criteria_legacy_observers_holds_state_change_and_reeval_pg(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let project = Uuid::new_v4();
    let user = Uuid::new_v4();
    seed_project(&pool, project, "OnCall Rules Co").await?;
    seed_user(&pool, user, "Riley Responder", "riley@acme.test").await?;
    let (inc_open, inc_ack, inc_res) = seed_incident_states(&pool, project).await?;
    let (alt_open, _, _) = seed_alert_states(&pool, project).await?;
    let inc_sev = seed_incident_severity(&pool, project, "Critical", 1).await?;
    let alt_sev = seed_alert_severity(&pool, project, "High", 1).await?;
    let mon_status = seed_monitor_status(&pool, project, "Down", 1, false).await?;

    let label_a = Uuid::new_v4();
    let label_mon = Uuid::new_v4();
    for (id, name) in [(label_a, "prod"), (label_mon, "tier1")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "isArchived", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, '#111111', FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("lbl-{}", id.simple()))
        .execute(&pool)
        .await?;
    }

    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "description", "monitorType", "currentMonitorStatusId", "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident", "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "isArchived", "isOwnerNotifiedOfResourceCreation", "keepMonitoringDuringIncidents", "keepResponseContent", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Checkout API Monitor', 'checkout-mon', 'Handles checkout payments', 'API', $3, FALSE, FALSE, FALSE, FALSE, TRUE, FALSE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(monitor_id)
    .bind(project)
    .bind(mon_status)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
        .bind(monitor_id)
        .bind(label_mon)
        .execute(&pool)
        .await?;

    // Policies: direct, responder, observer, archived
    let pol_direct = Uuid::new_v4();
    let pol_resp = Uuid::new_v4();
    let pol_obs = Uuid::new_v4();
    let pol_arch = Uuid::new_v4();
    for (pid, name, arch) in [
        (pol_direct, "Direct Policy", false),
        (pol_resp, "Responder Policy", false),
        (pol_obs, "Observer Policy", false),
        (pol_arch, "Archived Policy", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "isArchived", "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes", "acknowledgementTimeoutInMinutes", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, FALSE, 0, 15, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(project)
        .bind(name)
        .bind(format!("pol-{}", pid.simple()))
        .bind(arch)
        .execute(&pool)
        .await?;
    }

    // Legacy IncidentOnCallRule matching monitor + severity + label + monitorLabel + title/desc/monitor patterns
    let rule_legacy = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentOnCallRule" ("_id", "projectId", "name", "isEnabled", "pageAs", "whenToPage", "incidentTitlePattern", "incidentDescriptionPattern", "monitorNamePattern", "monitorDescriptionPattern", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Legacy Match', TRUE, 'Responders', 'Right Away', 'database', 'pool', 'Checkout', 'payments', NOW(), NOW(), 1)"#,
    )
    .bind(rule_legacy)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentOnCallRuleOnCallDutyPolicy" ("incidentOnCallRuleId", "onCallDutyPolicyId") VALUES ($1, $2), ($1, $3)"#)
        .bind(rule_legacy)
        .bind(pol_resp)
        .bind(pol_arch)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "IncidentOnCallRuleIncidentSeverity" ("incidentOnCallRuleId", "incidentSeverityId") VALUES ($1, $2)"#)
        .bind(rule_legacy)
        .bind(inc_sev)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "IncidentOnCallRuleIncidentLabel" ("incidentOnCallRuleId", "labelId") VALUES ($1, $2)"#)
        .bind(rule_legacy)
        .bind(label_a)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "IncidentOnCallRuleMonitor" ("incidentOnCallRuleId", "monitorId") VALUES ($1, $2)"#)
        .bind(rule_legacy)
        .bind(monitor_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "IncidentOnCallRuleMonitorLabel" ("incidentOnCallRuleId", "labelId") VALUES ($1, $2)"#)
        .bind(rule_legacy)
        .bind(label_mon)
        .execute(&pool)
        .await?;

    // Structured criteria IncidentOnCallRule (Observers + After OneUptime AI + rich filter operators)
    let rule_criteria = Uuid::new_v4();
    let criteria_json = json!({
        "filterCondition": "All",
        "filters": [
            { "field": "monitors", "operator": "HasAnyOf", "value": [monitor_id.to_string()] },
            { "field": "incidentSeverities", "operator": "HasAllOf", "value": [inc_sev.to_string()] },
            { "field": "incidentLabels", "operator": "HasAnyOf", "value": [label_a.to_string()] },
            { "field": "monitorLabels", "operator": "HasAnyOf", "value": [label_mon.to_string()] },
            { "field": "incidentTitlePattern", "operator": "Contains", "value": "database" },
            { "field": "incidentTitlePattern", "operator": "StartsWith", "value": "database" },
            { "field": "incidentTitlePattern", "operator": "EndsWith", "value": "exhausted" },
            { "field": "incidentTitlePattern", "operator": "NotEquals", "value": "unrelated" },
            { "field": "incidentDescriptionPattern", "operator": "MatchesPattern", "value": "pool.*full" },
            { "field": "incidentDescriptionPattern", "operator": "DoesNotMatchPattern", "value": "redis" },
            { "field": "monitorNamePattern", "operator": "Contains", "value": "checkout" },
            { "field": "monitorDescriptionPattern", "operator": "DoesNotContain", "value": "staging" }
        ]
    });
    sqlx::query(
        r#"INSERT INTO "IncidentOnCallRule" ("_id", "projectId", "name", "isEnabled", "pageAs", "whenToPage", "aiHoldTimeInMinutes", "criteria", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Criteria Observers AI', TRUE, 'Observers', 'After OneUptime AI', 10, $3, NOW(), NOW(), 1)"#,
    )
    .bind(rule_criteria)
    .bind(project)
    .bind(criteria_json)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentOnCallRuleOnCallDutyPolicy" ("incidentOnCallRuleId", "onCallDutyPolicyId") VALUES ($1, $2), ($1, $3)"#)
        .bind(rule_criteria)
        .bind(pol_obs)
        .bind(pol_resp) // responder precedence over observer!
        .execute(&pool)
        .await?;

    // Non-matching rule with invalid regex + (?!) never-match + Any filterCondition
    let rule_nomatch = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentOnCallRule" ("_id", "projectId", "name", "isEnabled", "pageAs", "whenToPage", "criteria", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'No Match Regex', TRUE, 'Responders', 'Right Away', $3, NOW(), NOW(), 1)"#,
    )
    .bind(rule_nomatch)
    .bind(project)
    .bind(json!({
        "filterCondition": "Any",
        "filters": [
            { "field": "incidentTitlePattern", "operator": "MatchesPattern", "value": "[invalid(" },
            { "field": "incidentTitlePattern", "operator": "MatchesPattern", "value": "(?!)" },
            { "field": "incidentTitlePattern", "operator": "Equals", "value": "nope" },
            { "field": "unknownField", "operator": "Equals", "value": "x" }
        ]
    }))
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentOnCallRuleOnCallDutyPolicy" ("incidentOnCallRuleId", "onCallDutyPolicyId") VALUES ($1, $2)"#)
        .bind(rule_nomatch)
        .bind(pol_obs)
        .execute(&pool)
        .await?;

    // Create Open Incident with direct policy, monitor, and label
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "description", "slug", "currentIncidentStateId", "incidentSeverityId", "declaredAt", "isOwnerNotifiedOfResourceCreation", "isScopedToStatusPages", "linkedAlertCount", "pauseMonitoring", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Database pool exhausted', 'Connection pool is full', $3, $4, $5, NOW(), TRUE, FALSE, 0, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(inc_id)
    .bind(project)
    .bind(format!("inc-{}", inc_id.simple()))
    .bind(inc_open)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentOnCallDutyPolicy" ("incidentId", "onCallDutyPolicyId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(pol_direct)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(label_a)
        .execute(&pool)
        .await?;

    let scheduled = schedule_on_call_policies_for_record_at(
        &pool,
        TriggeredRecordKind::Incident,
        project,
        inc_id,
        now,
    )
    .await?;
    assert!(scheduled.claimed_start);
    assert!(scheduled.matched_rule_ids.contains(&rule_legacy));
    assert!(scheduled.matched_rule_ids.contains(&rule_criteria));
    assert!(!scheduled.matched_rule_ids.contains(&rule_nomatch));
    assert!(scheduled.responder_policy_ids.contains(&pol_direct));
    assert!(scheduled.responder_policy_ids.contains(&pol_resp));
    assert!(scheduled.responder_policy_ids.contains(&pol_arch));
    assert_eq!(scheduled.observer_policy_ids, vec![pol_obs]);
    assert_eq!(scheduled.execution_log_ids.len(), 4);

    // Calling again deduplicates all already-started policies
    let second = schedule_on_call_policies_for_record_at(
        &pool,
        TriggeredRecordKind::Incident,
        project,
        inc_id,
        now,
    )
    .await?;
    assert!(!second.claimed_start);
    assert!(second.execution_log_ids.is_empty());

    // Archived policy log must have status = 'Error'
    let arch_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByIncidentId" = $1 AND "onCallDutyPolicyId" = $2"#,
    )
    .bind(inc_id)
    .bind(pol_arch)
    .fetch_one(&pool)
    .await?;
    assert_eq!(arch_status, "Error");

    // Put responder log into Waiting with aiHoldOutcome='Holding', and test reevaluate_waiting_runs_on_record_change_with_feed
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Waiting', "aiHoldOutcome" = 'Holding', "statusMessage" = 'Waiting for AI.'
           WHERE "triggeredByIncidentId" = $1 AND "onCallDutyPolicyId" = $2"#,
    )
    .bind(inc_id)
    .bind(pol_resp)
    .execute(&pool)
    .await?;
    // Also insert a Waiting run with "Waiting for on-call hours. " that must be skipped!
    let waiting_hours_log = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'Waiting', 'Waiting for on-call hours. Next shift at 09:00.', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(waiting_hours_log)
    .bind(project)
    .bind(pol_resp)
    .bind(inc_id)
    .execute(&pool)
    .await?;

    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let dash_url = DashboardUrl::new(true, "oneuptime.test");
    let feed_deps = PagingFeedDeps {
        pool: &pool,
        service: &svc,
        dashboard_url: &dash_url,
        workspace_messaging: None,
        cache: None,
    };
    let released = reevaluate_waiting_runs_on_record_change_with_feed(
        &pool,
        Some(feed_deps),
        TriggeredRecordKind::Incident,
        project,
        inc_id,
    )
    .await?;
    assert_eq!(
        released.len(),
        1,
        "only the non-on-call-hours Waiting run should be released"
    );
    assert!(!released.contains(&waiting_hours_log));

    let (rel_status, rel_ai_hold, early_reason): (String, Option<String>, Option<String>) =
        sqlx::query_as(
            r#"SELECT "status", "aiHoldOutcome", "pagingStartedEarlyReason"
               FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredByIncidentId" = $1 AND "onCallDutyPolicyId" = $2 AND "_id" <> $3"#,
        )
        .bind(inc_id)
        .bind(pol_resp)
        .bind(waiting_hours_log)
        .fetch_one(&pool)
        .await?;
    assert_eq!(rel_status, "Scheduled");
    assert_eq!(rel_ai_hold.as_deref(), Some("Handed off"));
    assert!(early_reason
        .as_deref()
        .is_some_and(|s| s.contains("Legacy Match")));

    // Exercise on_record_state_changed: Acknowledged -> Reopened (Open) -> Resolved
    let told = ou_db_pg::testing::ToldWorkflows::install(&pool);
    on_record_state_changed(
        &pool,
        Some(feed_deps),
        RecordStateChange {
            kind: TriggeredRecordKind::Incident,
            project_id: project,
            record_id: inc_id,
            state_id: inc_ack,
            previous_state_id: Some(inc_open),
            changed_by_user_id: None,
        },
        now,
    )
    .await?;
    let ack_timeout_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByIncidentId" = $1 AND "acknowledgementTimeoutStartedAt" IS NOT NULL"#,
    )
    .bind(inc_id)
    .fetch_one(&pool)
    .await?;
    assert!(ack_timeout_count >= 1);

    on_record_state_changed(
        &pool,
        Some(feed_deps),
        RecordStateChange {
            kind: TriggeredRecordKind::Incident,
            project_id: project,
            record_id: inc_id,
            state_id: inc_open,
            previous_state_id: Some(inc_ack),
            changed_by_user_id: None,
        },
        now + Duration::minutes(1),
    )
    .await?;
    let cleared_timeout_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByIncidentId" = $1 AND "acknowledgementTimeoutStartedAt" IS NOT NULL"#,
    )
    .bind(inc_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(cleared_timeout_count, 0);

    on_record_state_changed(
        &pool,
        Some(feed_deps),
        RecordStateChange {
            kind: TriggeredRecordKind::Incident,
            project_id: project,
            record_id: inc_id,
            state_id: inc_res,
            previous_state_id: Some(inc_open),
            changed_by_user_id: None,
        },
        now + Duration::minutes(2),
    )
    .await?;
    // The workflows that wait for a run hear that it ended, but not of one that only waited.
    let told = told.updated("OnCallDutyPolicyExecutionLog");
    let has_ended = |run: Uuid| {
        (told.iter()).any(|(id, columns)| {
            *id == run.to_string() && columns["status"] == "Execution Completed"
        })
    };
    assert!(has_ended(released[0]), "{told:?}");
    assert!(!has_ended(waiting_hours_log), "{told:?}");

    // Also exercise Alert, IncidentEpisode, AlertEpisode scheduling paths (and TestPage no-op)
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "projectId", "title", "description", "currentAlertStateId", "alertSeverityId", "monitorId", "isOwnerNotifiedOfAlertCreation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'High CPU Alert', 'CPU 99%', $3, $4, $5, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(alert_id)
    .bind(project)
    .bind(alt_open)
    .bind(alt_sev)
    .bind(monitor_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertOnCallDutyPolicy" ("alertId", "onCallDutyPolicyId") VALUES ($1, $2)"#,
    )
    .bind(alert_id)
    .bind(pol_direct)
    .execute(&pool)
    .await?;
    let alt_sched = schedule_on_call_policies_for_record_at(
        &pool,
        TriggeredRecordKind::Alert,
        project,
        alert_id,
        now,
    )
    .await?;
    assert_eq!(alt_sched.execution_log_ids.len(), 1);

    let inc_ep = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", "projectId", "title", "currentIncidentStateId", "incidentSeverityId", "incidentCount", "isManuallyCreated", "isOnCallPolicyExecuted", "isOwnerNotifiedOfEpisodeCreation", "isVisibleOnStatusPage", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Inc Ep', $3, $4, 1, TRUE, FALSE, TRUE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(inc_ep)
    .bind(project)
    .bind(inc_open)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentEpisodeOnCallDutyPolicy" ("incidentEpisodeId", "onCallDutyPolicyId") VALUES ($1, $2)"#)
        .bind(inc_ep)
        .bind(pol_direct)
        .execute(&pool)
        .await?;
    let iep_sched = schedule_on_call_policies_for_record_at(
        &pool,
        TriggeredRecordKind::IncidentEpisode,
        project,
        inc_ep,
        now,
    )
    .await?;
    assert_eq!(iep_sched.execution_log_ids.len(), 1);

    let alt_ep = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertCount", "isFlapping", "isManuallyCreated", "isOnCallPolicyExecuted", "isOwnerNotifiedOfEpisodeCreation", "reopenCount", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Alt Ep', $3, $4, 1, FALSE, TRUE, FALSE, TRUE, 0, NOW(), NOW(), 1)"#,
    )
    .bind(alt_ep)
    .bind(project)
    .bind(alt_open)
    .bind(alt_sev)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "AlertEpisodeOnCallDutyPolicy" ("alertEpisodeId", "onCallDutyPolicyId") VALUES ($1, $2)"#)
        .bind(alt_ep)
        .bind(pol_direct)
        .execute(&pool)
        .await?;
    let aep_sched = schedule_on_call_policies_for_record_at(
        &pool,
        TriggeredRecordKind::AlertEpisode,
        project,
        alt_ep,
        now,
    )
    .await?;
    assert_eq!(aep_sched.execution_log_ids.len(), 1);

    // TestPage returns empty default
    let tp = schedule_on_call_policies_for_record_at(
        &pool,
        TriggeredRecordKind::TestPage,
        project,
        Uuid::new_v4(),
        now,
    )
    .await?;
    assert!(tp.execution_log_ids.is_empty());

    Ok(())
}

// ============================================================================
// Test 3: hooks/user_overrides.rs + oncall_api/mod.rs (add-access, end-now, team/global/pending cover)
// ============================================================================

#[tokio::test]
async fn user_overrides_hooks_team_global_overlap_edit_feed_add_access_and_end_now_pg() -> TestResult
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let project = Uuid::new_v4();
    let owner = Uuid::new_v4();
    let ada = Uuid::new_v4();
    let invited = Uuid::new_v4();
    let invited_anon = Uuid::new_v4();
    let team = Uuid::new_v4();
    let label = Uuid::new_v4();
    let pol = Uuid::new_v4();
    let pol_unlabelled = Uuid::new_v4();
    let rota = Uuid::new_v4();
    let rota_unlabelled = Uuid::new_v4();

    seed_project(&pool, project, "Overrides Co").await?;
    seed_user(&pool, owner, "Owner", "owner@acme.test").await?;
    seed_user(&pool, ada, "Ada", "ada@acme.test").await?;
    seed_user(&pool, invited, "Invited Named", "inv1@acme.test").await?;
    seed_user(&pool, invited_anon, "", "inv2@acme.test").await?;

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Core', 'core', NOW(), NOW(), 1)"#,
    )
    .bind(team)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "inviteeName", "inviteeEmail", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, TRUE, NULL, NULL, NOW(), NOW(), 1),
                  (gen_random_uuid(), $1, $2, $4, TRUE, NULL, NULL, NOW(), NOW(), 1),
                  (gen_random_uuid(), $1, $2, $5, FALSE, 'Pending Pat', 'pat@acme.test', NOW(), NOW(), 1),
                  (gen_random_uuid(), $1, $2, $6, FALSE, NULL, 'anon@acme.test', NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(team)
    .bind(owner)
    .bind(ada)
    .bind(invited)
    .bind(invited_anon)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "isArchived", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'core-lbl', 'core-lbl', '#123456', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(label)
    .bind(project)
    .execute(&pool)
    .await?;
    for (pid, name, slug) in [
        (pol, "Core Policy", "core-pol"),
        (pol_unlabelled, "Other Policy", "other-pol"),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "isArchived", "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, FALSE, FALSE, 0, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(project)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyLabel" ("onCallDutyPolicyId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(pol)
    .bind(label)
    .execute(&pool)
    .await?;
    for (id, name) in [(rota, "Core Rota"), (rota_unlabelled, "Other Rota")] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $1::text, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLabel" ("onCallDutyPolicyScheduleId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(rota)
    .bind(label)
    .execute(&pool)
    .await?;

    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_dashboard_url(DashboardUrl::new(true, "oneuptime.test")),
    )?;
    let service_config = PgServiceConfig {
        hooks,
        encryption_secret: ENC_SECRET.to_string(),
        ..PgServiceConfig::default()
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        service_config.clone(),
    ));

    let resolver = Arc::new(InMemoryAuthResolver::new("overrides-jwt-secret"));
    let owner_token = sign_in_user(
        &resolver,
        project,
        owner,
        vec![UserPermission::allow("ProjectOwner")],
    )?;
    // Caller with ManageTeamOnCallDutyPolicyUserOverride scoped ONLY to `label` & `team`
    let mut team_perm = UserPermission::allow("ManageTeamOnCallDutyPolicyUserOverride");
    team_perm.label_ids = vec![label.to_string()];
    team_perm.team_id = Some(team.to_string());
    let team_narrow_token = sign_in_user(
        &resolver,
        project,
        ada,
        vec![
            team_perm,
            UserPermission::allow("ReadOnCallDutyPolicyUserOverride"),
            UserPermission::allow("OnCallViewer"),
        ],
    )?;
    // Caller with ManageTeamOnCallDutyPolicyUserOverride with NO team_id (API-key style -> NO_TEAM_REFUSAL)
    let no_team_user = Uuid::new_v4();
    seed_user(&pool, no_team_user, "NoTeam", "noteam@acme.test").await?;
    let no_team_token = sign_in_user(
        &resolver,
        project,
        no_team_user,
        vec![
            UserPermission::allow("ManageTeamOnCallDutyPolicyUserOverride"),
            UserPermission::allow("OnCallViewer"),
        ],
    )?;

    // Build combined router (CRUD + domain custom routes for add-access and end-now). Its clock
    // is behind, so the minute always turns between End Now and the checks of its edit.
    let pressed_at = now - Duration::minutes(2);
    let state = build_state_with_pg(
        &pool,
        pressed_at,
        Arc::clone(&resolver),
        Some(Arc::clone(&service)),
        SetupHealthSettings::default(),
    );
    let custom_app = axum::Router::new().nest("/api", build_router(Arc::clone(&state)));
    let crud_app = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        auth_resolver: Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        service_config,
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });

    // 1. POST /api/on-call-duty-policy-user-override/add-access (owner vs narrow labelled team caller + bad payload)
    let (st_owner, body_owner) = http_call(
        &custom_app,
        Method::POST,
        "/api/on-call-duty-policy-user-override/add-access",
        project,
        &owner_token,
        Some(json!({ "onCallDutyPolicyIds": [pol.to_string(), pol_unlabelled.to_string()] })),
    )
    .await?;
    assert_eq!(st_owner, StatusCode::OK, "body: {body_owner}");
    assert_eq!(body_owner["global"], true);
    assert_eq!(
        body_owner["onCallDutyPolicyIds"].as_array().map(Vec::len),
        Some(2)
    );

    let (st_narrow, body_narrow) = http_call(
        &custom_app,
        Method::POST,
        "/api/on-call-duty-policy-user-override/add-access",
        project,
        &team_narrow_token,
        Some(json!({ "onCallDutyPolicyIds": [pol.to_string(), pol_unlabelled.to_string()] })),
    )
    .await?;
    assert_eq!(st_narrow, StatusCode::OK, "body: {body_narrow}");
    assert_eq!(body_narrow["global"], false);
    assert_eq!(body_narrow["onCallDutyPolicyIds"], json!([pol.to_string()]));
    assert_eq!(body_narrow["onCallDutyPolicyScheduleIds"], json!([]));

    // The schedules asked about, each by an add's own checks (#16273): never one there is not.
    for (token, may) in [
        (&owner_token, vec![rota, rota_unlabelled]),
        (&team_narrow_token, vec![rota]),
        (&no_team_token, vec![rota, rota_unlabelled]),
    ] {
        let (status, body) = http_call(
            &custom_app,
            Method::POST,
            "/api/on-call-duty-policy-user-override/add-access",
            project,
            token,
            Some(json!({
                "onCallDutyPolicyScheduleIds": [
                    rota.to_string().to_uppercase(), rota_unlabelled, Uuid::new_v4(), rota,
                ],
            })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        assert_eq!(body["onCallDutyPolicyScheduleIds"], json!(may), "{body}");
        assert_eq!(body["onCallDutyPolicyIds"], json!([]), "{body}");
    }

    for (key, said) in [
        ("onCallDutyPolicyIds", "on-call policy"),
        ("onCallDutyPolicyScheduleIds", "on-call schedule"),
    ] {
        let (st_bad, body_bad) = http_call(
            &custom_app,
            Method::POST,
            "/api/on-call-duty-policy-user-override/add-access",
            project,
            &owner_token,
            Some(json!({ key: ["not-a-uuid"] })),
        )
        .await?;
        assert_eq!(st_bad, StatusCode::BAD_REQUEST);
        let told = body_bad.to_string();
        assert!(
            told.contains(&format!("{key} must be a list of {said} IDs.")),
            "{told}"
        );
    }

    // 2. No-team caller refused with USER_OVERRIDE_TEAM_NO_TEAM_REFUSAL
    let s1 = (now + Duration::hours(2)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let e1 = (now + Duration::hours(4)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let (st_noteam, body_noteam) = http_call(
        &crud_app,
        Method::POST,
        "/api/on-call-duty-policy-user-override",
        project,
        &no_team_token,
        Some(json!({
            "data": {
                "onCallDutyPolicyId": pol.to_string(),
                "overrideUserId": ada.to_string(),
                "routeAlertsToUserId": owner.to_string(),
                "startsAt": s1,
                "endsAt": e1
            }
        })),
    )
    .await?;
    assert_eq!(
        st_noteam,
        StatusCode::UNPROCESSABLE_ENTITY,
        "body: {body_noteam}"
    );
    let noteam_err = body_noteam["error"]
        .as_str()
        .or_else(|| body_noteam["message"].as_str())
        .unwrap_or("");
    assert!(
        noteam_err.contains(USER_OVERRIDE_TEAM_NO_TEAM_REFUSAL),
        "unexpected err: {body_noteam}"
    );

    // 3. Create override with pending-named invitee cover (exercises cover_not_joined Some(true) & Some(false)!)
    let (st_inv1, body_inv1) = http_call(
        &crud_app,
        Method::POST,
        "/api/on-call-duty-policy-user-override",
        project,
        &owner_token,
        Some(json!({
            "data": {
                "onCallDutyPolicyId": pol.to_string(),
                "overrideUserId": ada.to_string(),
                "routeAlertsToUserId": invited.to_string(),
                "startsAt": s1,
                "endsAt": e1
            }
        })),
    )
    .await?;
    assert_eq!(st_inv1, StatusCode::OK, "body: {body_inv1}");
    let ov1_id = body_inv1["_id"].as_str().ok_or("missing _id")?.to_string();

    // Overlap refusal mentions Pending Pat (pending invitee display name)
    let (st_ovl, body_ovl) = http_call(
        &crud_app,
        Method::POST,
        "/api/on-call-duty-policy-user-override",
        project,
        &owner_token,
        Some(json!({
            "data": {
                "onCallDutyPolicyId": pol.to_string(),
                "overrideUserId": ada.to_string(),
                "routeAlertsToUserId": owner.to_string(),
                "startsAt": s1,
                "endsAt": e1
            }
        })),
    )
    .await?;
    assert_eq!(st_ovl, StatusCode::BAD_REQUEST, "ovl: {body_ovl}");
    let ovl_err = body_ovl["error"]
        .as_str()
        .or_else(|| body_ovl["message"].as_str())
        .unwrap_or("");
    assert!(
        ovl_err.contains("Pending Pat"),
        "expected Pending Pat in: {body_ovl}"
    );

    // Edit ov1: switch cover to pending anonymous invitee (Some(false)), change start & end
    let s1_new = (now + Duration::hours(3)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let e1_new = (now + Duration::hours(5)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let (st_upd, body_upd) = http_call(
        &crud_app,
        Method::PUT,
        &format!("/api/on-call-duty-policy-user-override/{ov1_id}"),
        project,
        &owner_token,
        Some(json!({
            "data": {
                "routeAlertsToUserId": invited_anon.to_string(),
                "startsAt": s1_new,
                "endsAt": e1_new
            }
        })),
    )
    .await?;
    assert_eq!(st_upd, StatusCode::OK, "upd: {body_upd}");

    // Narrow labelled team caller is refused editing an override naming a pending invitee
    let (st_upd_team_refused, _) = http_call(
        &crud_app,
        Method::PUT,
        &format!("/api/on-call-duty-policy-user-override/{ov1_id}"),
        project,
        &team_narrow_token,
        Some(json!({
            "data": { "routeAlertsToUserId": owner.to_string() }
        })),
    )
    .await?;
    assert_eq!(st_upd_team_refused, StatusCode::UNPROCESSABLE_ENTITY);

    // Once owner sets cover to accepted team member `owner`, narrow labelled team caller can edit ov1
    let (st_upd_owner, _) = http_call(
        &crud_app,
        Method::PUT,
        &format!("/api/on-call-duty-policy-user-override/{ov1_id}"),
        project,
        &owner_token,
        Some(json!({
            "data": { "routeAlertsToUserId": owner.to_string() }
        })),
    )
    .await?;
    assert_eq!(st_upd_owner, StatusCode::OK);
    let (st_upd_team, body_upd_team) = http_call(
        &crud_app,
        Method::PUT,
        &format!("/api/on-call-duty-policy-user-override/{ov1_id}"),
        project,
        &team_narrow_token,
        Some(json!({
            "data": { "routeAlertsToUserId": Value::Null }
        })),
    )
    .await?;
    assert_eq!(st_upd_team, StatusCode::OK, "upd_team: {body_upd_team}");

    // 4. Create currently active override (started 30m ago, ends 2h from now) & call POST .../end-now
    let active_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "projectId", "onCallDutyPolicyId", "overrideUserId", "routeAlertsToUserId", "startsAt", "endsAt", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, $7, NOW(), NOW(), 1)"#,
    )
    .bind(active_id)
    .bind(project)
    .bind(pol)
    .bind(owner)
    .bind(ada)
    .bind(now - Duration::minutes(30))
    .bind(now + Duration::hours(2))
    .execute(&pool)
    .await?;

    // Missing override -> 404
    let (st_404, _) = http_call(
        &custom_app,
        Method::POST,
        &format!(
            "/api/on-call-duty-policy-user-override/{}/end-now",
            Uuid::new_v4()
        ),
        project,
        &owner_token,
        None,
    )
    .await?;
    assert_eq!(st_404, StatusCode::NOT_FOUND);

    // Active override -> ends at now (200)
    let (st_end, body_end) = http_call(
        &custom_app,
        Method::POST,
        &format!("/api/on-call-duty-policy-user-override/{active_id}/end-now"),
        project,
        &owner_token,
        None,
    )
    .await?;
    assert_eq!(st_end, StatusCode::OK, "end-now: {body_end}");
    assert_eq!(body_end["_id"], active_id.to_string());
    let ended_at: DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "endsAt" FROM "OnCallDutyPolicyUserOverride" WHERE "_id" = $1"#,
    )
    .bind(active_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ended_at.timestamp(), pressed_at.timestamp() / 60 * 60);

    // Delete ov1 -> feed entry UserOverrideRemoved written
    let (st_del, _) = http_call(
        &crud_app,
        Method::DELETE,
        &format!("/api/on-call-duty-policy-user-override/{ov1_id}"),
        project,
        &owner_token,
        None,
    )
    .await?;
    assert_eq!(st_del, StatusCode::OK);
    let feed_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyFeed" WHERE "onCallDutyPolicyId" = $1"#,
    )
    .bind(pol)
    .fetch_one(&pool)
    .await?;
    assert!(
        feed_count >= 3,
        "expected Added, Changed, Removed feed items"
    );

    Ok(())
}

// ============================================================================
// Test 4: domain_jobs.rs (auto_resolve, resolve_inactive, SLA, recurring maintenance, registry)
// ============================================================================

#[tokio::test]
async fn domain_jobs_auto_resolve_inactive_sla_maintenance_and_registry_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let project = Uuid::new_v4();
    let user = Uuid::new_v4();
    let team = Uuid::new_v4();
    seed_project(&pool, project, "Jobs Co").await?;
    seed_user(&pool, user, "Jules Ops", "jules@acme.test").await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'SRE', 'sre', NOW(), NOW(), 1)"#,
    )
    .bind(team)
    .bind(project)
    .execute(&pool)
    .await?;
    let (inc_open, inc_ack, inc_res) = seed_incident_states(&pool, project).await?;
    let (alt_open, alt_ack, alt_res) = seed_alert_states(&pool, project).await?;
    let inc_sev = seed_incident_severity(&pool, project, "Sev1", 1).await?;
    let alt_sev = seed_alert_severity(&pool, project, "Sev1", 1).await?;
    let mon_status = seed_monitor_status(&pool, project, "Operational", 1, true).await?;

    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_dashboard_url(DashboardUrl::new(true, "oneuptime.test")),
    )?;
    let service_config = PgServiceConfig {
        hooks,
        encryption_secret: ENC_SECRET.to_string(),
        ..PgServiceConfig::default()
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        service_config.clone(),
    ));
    let deps = ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(10_000)),
    );
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_workers::register_executors(&mut registry, &deps);
    register_executors(&mut registry, &deps);

    let run_job = |name: &'static str| {
        let reg = &registry;
        async move {
            let spec = find_job_spec(name, false).ok_or_else(|| format!("missing job {name}"))?;
            let ctx = WorkerJobContext::new(name, spec.queue, json!({}), JobDeadline::none());
            let res = reg.resolve(spec).execute(spec, &ctx).await?;
            notices_on_their_way::finish().await;
            Ok::<u64, Box<dyn std::error::Error + Send + Sync>>(res.records_processed)
        }
    };

    // --- 1. IncidentEpisode:AutoResolve (empty clears allIncidentsResolvedAt; all-acked -> auto-ack; all-resolved -> auto-resolve) ---
    let inc_ep_empty = Uuid::new_v4();
    let inc_ep_ack = Uuid::new_v4();
    let inc_ep_res = Uuid::new_v4();
    let inc_ep_inactive = Uuid::new_v4();
    let inc_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentGroupingRule" ("_id", "projectId", "name", "priority", "isEnabled", "enableResolveDelay", "resolveDelayMinutes", "enableInactivityTimeout", "inactivityTimeoutMinutes", "enableMinimumIncidentCount", "minimumIncidentCount", "enableReopenWindow", "reopenWindowMinutes", "enableTimeWindow", "timeWindowMinutes", "groupByAffectedResource", "groupByConnectedServices", "groupByIncidentLabels", "groupByIncidentTitle", "groupByMonitor", "groupByMonitorLabels", "groupBySeverity", "showEpisodeOnStatusPage", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Inc Group', 1, TRUE, FALSE, 0, TRUE, 30, FALSE, 1, FALSE, 0, FALSE, 0, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(inc_rule)
    .bind(project)
    .execute(&pool)
    .await?;
    for (ep_id, title, all_res_at, rule_id, last_added) in [
        (
            inc_ep_empty,
            "Empty Ep",
            Some(now - Duration::minutes(10)),
            None,
            now,
        ),
        (
            inc_ep_ack,
            "Ack Ep",
            Some(now - Duration::minutes(10)),
            None,
            now,
        ),
        (inc_ep_res, "Resolve Ep", None, Some(inc_rule), now),
        (
            inc_ep_inactive,
            "Inactive Ep",
            None,
            Some(inc_rule),
            now - Duration::hours(2),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentEpisode" ("_id", "projectId", "title", "currentIncidentStateId", "incidentSeverityId", "incidentCount", "allIncidentsResolvedAt", "incidentGroupingRuleId", "groupingKey", "lastIncidentAddedAt", "isManuallyCreated", "isOnCallPolicyExecuted", "isOwnerNotifiedOfEpisodeCreation", "isVisibleOnStatusPage", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, 1, $6, $7, 'gk', $8, TRUE, FALSE, TRUE, FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(ep_id)
        .bind(project)
        .bind(title)
        .bind(inc_open)
        .bind(inc_sev)
        .bind(all_res_at)
        .bind(rule_id)
        .bind(last_added)
        .execute(&pool)
        .await?;
    }
    let inc_acked_member = Uuid::new_v4();
    let inc_res_member = Uuid::new_v4();
    for (iid, state_id, ep_id) in [
        (inc_acked_member, inc_ack, inc_ep_ack),
        (inc_res_member, inc_res, inc_ep_res),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "declaredAt", "isOwnerNotifiedOfResourceCreation", "isScopedToStatusPages", "linkedAlertCount", "pauseMonitoring", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Member Inc', $3, $4, $5, NOW(), TRUE, FALSE, 0, FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(iid)
        .bind(project)
        .bind(format!("mi-{}", iid.simple()))
        .bind(state_id)
        .bind(inc_sev)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentEpisodeMember" ("_id", "projectId", "incidentEpisodeId", "incidentId", "addedBy", "isFirstMembership", "isOwnerNotifiedOfIncidentAdded", "createdAt", "updatedAt", "version")
               VALUES (gen_random_uuid(), $1, $2, $3, 'Manual', TRUE, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(project)
        .bind(ep_id)
        .bind(iid)
        .execute(&pool)
        .await?;
    }

    let inc_auto = run_job("IncidentEpisode:AutoResolve").await?;
    assert_eq!(inc_auto, 2, "ack ep + resolve ep should transition");
    let empty_cleared: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "allIncidentsResolvedAt" FROM "IncidentEpisode" WHERE "_id" = $1"#,
    )
    .bind(inc_ep_empty)
    .fetch_one(&pool)
    .await?;
    assert!(empty_cleared.is_none());

    let inc_inact = run_job("IncidentEpisode:ResolveInactiveEpisodes").await?;
    assert_eq!(inc_inact, 1);

    // --- 2. AlertEpisode:AutoResolve (flapping cooldown wait + immediate resolve + auto-ack) & ResolveInactiveEpisodes ---
    let alt_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertGroupingRule" ("_id", "projectId", "name", "priority", "isEnabled", "enableFlappingDetection", "flappingAlertCountThreshold", "flappingCooldownMinutes", "flappingWindowMinutes", "enableResolveDelay", "resolveDelayMinutes", "enableInactivityTimeout", "inactivityTimeoutMinutes", "enableMinimumAlertCount", "minimumAlertCount", "enableReopenWindow", "reopenWindowMinutes", "enableTimeWindow", "timeWindowMinutes", "groupByAffectedResource", "groupByAlertLabels", "groupByAlertTitle", "groupByConnectedServices", "groupByMonitor", "groupByMonitorLabels", "groupBySeriesFingerprint", "groupBySeverity", "suppressAlertNotifications", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Alt Group', 1, TRUE, TRUE, 3, 60, 10, FALSE, 0, TRUE, 20, FALSE, 1, FALSE, 0, FALSE, 0, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(alt_rule)
    .bind(project)
    .execute(&pool)
    .await?;
    let alt_ep_flap = Uuid::new_v4();
    let alt_ep_ack = Uuid::new_v4();
    let alt_ep_inact = Uuid::new_v4();
    for (ep_id, title, is_flap, rule_id, last_added) in [
        (alt_ep_flap, "Flapping Ep", true, Some(alt_rule), now),
        (alt_ep_ack, "Ack Alt Ep", false, None, now),
        (
            alt_ep_inact,
            "Inact Alt Ep",
            false,
            Some(alt_rule),
            now - Duration::hours(1),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertEpisode" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertCount", "isFlapping", "alertGroupingRuleId", "groupingKey", "lastAlertAddedAt", "isManuallyCreated", "isOnCallPolicyExecuted", "isOwnerNotifiedOfEpisodeCreation", "reopenCount", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, 1, $6, $7, 'agk', $8, TRUE, FALSE, TRUE, 0, NOW(), NOW(), 1)"#,
        )
        .bind(ep_id)
        .bind(project)
        .bind(title)
        .bind(alt_open)
        .bind(alt_sev)
        .bind(is_flap)
        .bind(rule_id)
        .bind(last_added)
        .execute(&pool)
        .await?;
    }
    let alt_m_res = Uuid::new_v4();
    let alt_m_ack = Uuid::new_v4();
    for (aid, state_id, ep_id) in [
        (alt_m_res, alt_res, alt_ep_flap),
        (alt_m_ack, alt_ack, alt_ep_ack),
    ] {
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "isOwnerNotifiedOfAlertCreation", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Member Alt', $3, $4, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(aid)
        .bind(project)
        .bind(state_id)
        .bind(alt_sev)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertEpisodeMember" ("_id", "projectId", "alertEpisodeId", "alertId", "addedBy", "isFirstMembership", "isOwnerNotifiedOfAlertAdded", "createdAt", "updatedAt", "version")
               VALUES (gen_random_uuid(), $1, $2, $3, 'Manual', TRUE, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(project)
        .bind(ep_id)
        .bind(aid)
        .execute(&pool)
        .await?;
    }

    let alt_auto = run_job("AlertEpisode:AutoResolve").await?;
    assert_eq!(
        alt_auto, 2,
        "flapping ep is acknowledged as it waits for its cooldown, and ack ep is too"
    );
    for episode in [alt_ep_flap, alt_ep_ack] {
        let state: Uuid = sqlx::query_scalar(
            r#"SELECT "currentAlertStateId" FROM "AlertEpisode" WHERE "_id" = $1"#,
        )
        .bind(episode)
        .fetch_one(&pool)
        .await?;
        assert_eq!(state, alt_ack);
    }
    let alt_inact = run_job("AlertEpisode:ResolveInactiveEpisodes").await?;
    assert_eq!(alt_inact, 1);

    // --- 3. IncidentSla:CheckSlaBreaches & IncidentSla:SendNoteReminders ---
    let sla_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSlaRule" ("_id", "projectId", "name", "order", "isEnabled", "responseTimeInMinutes", "resolutionTimeInMinutes", "atRiskThresholdInPercentage", "internalNoteReminderIntervalInMinutes", "publicNoteReminderIntervalInMinutes", "internalNoteReminderTemplate", "publicNoteReminderTemplate", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Sev1 SLA', 1, TRUE, 10, 60, 80, 15, 15, 'Internal reminder for {{incidentTitle}}', 'Public update for {{incidentTitle}}', NOW(), NOW(), 1)"#,
    )
    .bind(sla_rule)
    .bind(project)
    .execute(&pool)
    .await?;

    let inc_breach = Uuid::new_v4();
    let inc_at_risk = Uuid::new_v4();
    let inc_resolved_sla = Uuid::new_v4();
    for (iid, state_id, title) in [
        (inc_breach, inc_open, "Breached Incident"),
        (inc_at_risk, inc_open, "AtRisk Incident"),
        (inc_resolved_sla, inc_res, "Already Resolved"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "declaredAt", "isOwnerNotifiedOfResourceCreation", "isScopedToStatusPages", "linkedAlertCount", "pauseMonitoring", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, $6, NOW(), TRUE, FALSE, 0, FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(iid)
        .bind(project)
        .bind(title)
        .bind(format!("sla-{}", iid.simple()))
        .bind(state_id)
        .bind(inc_sev)
        .execute(&pool)
        .await?;
    }
    // Breached SLA (response & resolution past)
    sqlx::query(
        r#"INSERT INTO "IncidentSla" ("_id", "projectId", "incidentId", "incidentSlaRuleId", "slaStartedAt", "responseDeadline", "resolutionDeadline", "status", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, NOW() - INTERVAL '2 hours', NOW() - INTERVAL '1 hour', NOW() - INTERVAL '10 minutes', 'On Track', NOW(), NOW(), 1),
                  (gen_random_uuid(), $1, $4, $3, NOW() - INTERVAL '9 minutes', NOW() + INTERVAL '1 minute', NOW() + INTERVAL '51 minutes', 'On Track', NOW(), NOW(), 1),
                  (gen_random_uuid(), $1, $5, $3, NOW() - INTERVAL '30 minutes', NOW() + INTERVAL '10 minutes', NOW() + INTERVAL '30 minutes', 'On Track', NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(inc_breach)
    .bind(sla_rule)
    .bind(inc_at_risk)
    .bind(inc_resolved_sla)
    .execute(&pool)
    .await?;

    let sla_updated = run_job("IncidentSla:CheckSlaBreaches").await?;
    assert_eq!(
        sla_updated, 3,
        "breached + at-risk + auto-closed resolved SLA"
    );

    let notes_sent = run_job("IncidentSla:SendNoteReminders").await?;
    assert!(notes_sent >= 2, "internal + public reminder notes posted");

    // --- 4. ScheduledMaintenance:ScheduleRecurringEvents ---
    let sched_state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "projectId", "name", "slug", "color", "order", "isScheduledState", "isArchived", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Scheduled', 'scheduled', '#3366ff', 1, TRUE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(sched_state)
    .bind(project)
    .execute(&pool)
    .await?;
    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident", "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "isArchived", "isOwnerNotifiedOfResourceCreation", "keepMonitoringDuringIncidents", "keepResponseContent", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Maint Mon', 'maint-mon', 'API', $3, FALSE, FALSE, FALSE, FALSE, TRUE, FALSE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(mon_id)
    .bind(project)
    .bind(mon_status)
    .execute(&pool)
    .await?;
    let tpl_id = Uuid::new_v4();
    let first_sched = now - Duration::minutes(10);
    let first_start = now + Duration::hours(2);
    let first_end = now + Duration::hours(3);
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceTemplate" (
               "_id", "projectId", "templateName", "title", "description", "slug",
               "isRecurringEvent", "recurringInterval", "firstEventScheduledAt", "firstEventStartsAt",
               "firstEventEndsAt", "scheduleNextEventAt", "changeMonitorStatusToId", "timezone",
               "shouldStatusPageSubscribersBeNotifiedOnEventCreated",
               "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing",
               "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Weekly Patch', 'Weekly DB Patch', 'OS updates', 'weekly-patch',
               TRUE, '{"_type":"Recurring","value":{"intervalType":"Week","intervalCount":{"_type":"PositiveNumber","value":1}}}'::jsonb,
               $3, $4, $5, $3, $6, 'UTC', FALSE, FALSE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(tpl_id)
    .bind(project)
    .bind(first_sched)
    .bind(first_start)
    .bind(first_end)
    .bind(mon_status)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "ScheduledMaintenanceTemplateMonitor" ("scheduledMaintenanceTemplateId", "monitorId") VALUES ($1, $2)"#)
        .bind(tpl_id)
        .bind(mon_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceTemplateOwnerUser" ("_id", "projectId", "scheduledMaintenanceTemplateId", "userId", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(tpl_id)
    .bind(user)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceTemplateOwnerTeam" ("_id", "projectId", "scheduledMaintenanceTemplateId", "teamId", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(tpl_id)
    .bind(team)
    .execute(&pool)
    .await?;

    let maint_created = run_job("ScheduledMaintenance:ScheduleRecurringEvents").await?;
    assert_eq!(maint_created, 1);

    // --- 5. AlertIncidentRule:DeclareIncidentsWhenWaitIsUp & 3 Owner Reminder jobs via registry ---
    let _ = run_job("AlertIncidentRule:DeclareIncidentsWhenWaitIsUp").await?;
    let _ = run_job("IncidentOwner:SendUnresolvedReminderNotification").await?;
    let _ = run_job("AlertOwner:SendUnresolvedReminderNotification").await?;
    let _ = run_job("ScheduledMaintenanceOwner:SendUnresolvedReminderNotification").await?;

    Ok(())
}

// ============================================================================
// Test 5: custom_channel_actions.rs (acknowledge, escalate, resolve, refusals)
// ============================================================================

#[tokio::test]
async fn custom_channel_actions_acknowledge_escalate_resolve_and_refusals_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let project = Uuid::new_v4();
    let user = Uuid::new_v4();
    let user2 = Uuid::new_v4();
    let team = Uuid::new_v4();
    seed_project(&pool, project, "Custom Channel Co").await?;
    seed_user(&pool, user, "Casey OnCall", "casey@acme.test").await?;
    seed_user(&pool, user2, "Dana Escalation", "dana@acme.test").await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Responders', 'responders', NOW(), NOW(), 1)"#,
    )
    .bind(team)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, 'ProjectOwner', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(team)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(team)
    .bind(user)
    .execute(&pool)
    .await?;

    let (inc_open, _, _) = seed_incident_states(&pool, project).await?;
    let inc_sev = seed_incident_severity(&pool, project, "Critical", 1).await?;
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "declaredAt", "isOwnerNotifiedOfResourceCreation", "isScopedToStatusPages", "linkedAlertCount", "pauseMonitoring", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Gateway Timeout', 'gw-timeout', $3, $4, NOW(), TRUE, FALSE, 0, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(inc_id)
    .bind(project)
    .bind(inc_open)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    let pol_id = Uuid::new_v4();
    let esc1 = Uuid::new_v4();
    let esc2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "isArchived", "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Custom Pol', 'custom-pol', FALSE, FALSE, 0, NOW(), NOW(), 1)"#,
    )
    .bind(pol_id)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "projectId", "onCallDutyPolicyId", "name", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'L1', 1, NOW(), NOW(), 1), ($4, $2, $3, 'L2', 2, NOW(), NOW(), 1)"#,
    )
    .bind(esc1)
    .bind(project)
    .bind(pol_id)
    .bind(esc2)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), $1, $2, $3, $4, NOW(), NOW(), 1),
                  (gen_random_uuid(), $1, $2, $5, $6, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(pol_id)
    .bind(esc1)
    .bind(user)
    .bind(esc2)
    .bind(user2)
    .execute(&pool)
    .await?;

    let exec_log = Uuid::new_v4();
    let exec_tl = Uuid::new_v4();
    let user_log = Uuid::new_v4();
    let notif_sms = Uuid::new_v4();
    let notif_email_only = Uuid::new_v4();
    let user_sms = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "UserSMS" ("_id", "projectId", "userId", "phone", "verificationCode", "isVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, '+15550001111', '123456', TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(user_sms)
    .bind(project)
    .bind(user)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "lastExecutedEscalationRuleId", "lastExecutedEscalationRuleOrder", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'Executing', 'Paging L1', 'Incident Created', $5, 1, NOW(), NOW(), 1)"#,
    )
    .bind(exec_log)
    .bind(project)
    .bind(pol_id)
    .bind(inc_id)
    .bind(esc1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyEscalationRuleId", "alertSentToUserId", "status", "statusMessage", "userNotificationEventType", "isNextInRotation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, 'Notification Sent', 'Sent', 'Incident Created', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(exec_tl)
    .bind(project)
    .bind(pol_id)
    .bind(exec_log)
    .bind(esc1)
    .bind(user)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" ("_id", "projectId", "userId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(user_log)
    .bind(project)
    .bind(user)
    .bind(pol_id)
    .bind(esc1)
    .bind(exec_log)
    .bind(exec_tl)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "projectId", "userId", "userNotificationLogId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "triggeredByIncidentId", "userSmsId", "status", "statusMessage", "userNotificationEventType", "isAcknowledged", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'Sent', 'SMS sent', 'Incident Created', FALSE, NOW(), NOW(), 1),
                  ($11, $2, $3, $4, $5, $6, $7, $8, $9, NULL, 'Sent', 'Email sent', 'Incident Created', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(notif_sms)
    .bind(project)
    .bind(user)
    .bind(user_log)
    .bind(pol_id)
    .bind(esc1)
    .bind(exec_log)
    .bind(exec_tl)
    .bind(inc_id)
    .bind(user_sms)
    .bind(notif_email_only)
    .execute(&pool)
    .await?;

    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_dashboard_url(DashboardUrl::new(true, "oneuptime.test")),
    )?;
    let service_config = PgServiceConfig {
        hooks,
        encryption_secret: ENC_SECRET.to_string(),
        ..PgServiceConfig::default()
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        service_config.clone(),
    ));
    let resolver = Arc::new(InMemoryAuthResolver::new("cca-jwt-secret"));
    let _ = sign_in_user(
        &resolver,
        project,
        user,
        vec![UserPermission::allow("ProjectOwner")],
    )?;
    let state = build_state_with_pg(
        &pool,
        now,
        Arc::clone(&resolver),
        Some(service),
        SetupHealthSettings::default(),
    );

    let sign_tok = |nid: Uuid| -> TestResult<String> {
        let tok = ou_crypto::sign_hs256_jwt(
            &json!({
                "purpose": CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE,
                "notification": nid.to_string(),
                "exp": (now + Duration::hours(1)).timestamp()
            }),
            SIGNING_KEY,
        )?;
        Ok(tok)
    };
    let tok_sms = sign_tok(notif_sms)?;
    let tok_email = sign_tok(notif_email_only)?;
    let missing_id = Uuid::new_v4();
    let tok_missing = sign_tok(missing_id)?;

    // Refusals: unknown action, invalid uuid, bad token, missing notification, carries_links = false
    assert!(
        custom_channel_act(&state, &notif_sms.to_string(), "snooze", Some(&tok_sms))
            .await
            .is_err()
    );
    assert!(
        custom_channel_act(&state, "bad-uuid", "acknowledge", Some(&tok_sms))
            .await
            .is_err()
    );
    let bad_tok =
        custom_channel_act(&state, &notif_sms.to_string(), "acknowledge", Some("bad")).await;
    assert!(bad_tok
        .err()
        .is_some_and(|e| e.to_string().contains(CUSTOM_CHANNEL_INVALID_LINK_MESSAGE)));
    let missing_res = custom_channel_act(
        &state,
        &missing_id.to_string(),
        "acknowledge",
        Some(&tok_missing),
    )
    .await;
    assert!(missing_res
        .err()
        .is_some_and(|e| e.to_string().contains(CUSTOM_CHANNEL_INVALID_LINK_MESSAGE)));
    let no_links = custom_channel_act(
        &state,
        &notif_email_only.to_string(),
        "acknowledge",
        Some(&tok_email),
    )
    .await;
    assert!(no_links.err().is_some_and(|e| e
        .to_string()
        .contains(CUSTOM_CHANNEL_NOT_A_CHANNEL_PAGE_MESSAGE)));

    // 1. Escalate -> Escalated (to L2 user2)
    let esc_ans =
        custom_channel_act(&state, &notif_sms.to_string(), "escalate", Some(&tok_sms)).await?;
    assert_eq!(esc_ans.action, CustomChannelAction::Escalate);
    assert_eq!(esc_ans.result, CustomChannelActionResult::Escalated);

    // Second escalate for same user -> NotEscalated
    let esc_again =
        custom_channel_act(&state, &notif_sms.to_string(), "escalate", Some(&tok_sms)).await?;
    assert_eq!(esc_again.result, CustomChannelActionResult::NotEscalated);

    // 2. Acknowledge -> Acknowledged, second time -> AlreadyAcknowledged
    let ack1 = custom_channel_act(
        &state,
        &notif_sms.to_string(),
        "acknowledge",
        Some(&tok_sms),
    )
    .await?;
    assert_eq!(ack1.result, CustomChannelActionResult::Acknowledged);
    let ack2 = custom_channel_act(
        &state,
        &notif_sms.to_string(),
        "acknowledge",
        Some(&tok_sms),
    )
    .await?;
    assert_eq!(ack2.result, CustomChannelActionResult::AlreadyAcknowledged);

    // 3. Resolve -> Resolved (creates IncidentStateTimeline as member!), second time -> AlreadyResolved
    let res1 =
        custom_channel_act(&state, &notif_sms.to_string(), "resolve", Some(&tok_sms)).await?;
    assert_eq!(res1.result, CustomChannelActionResult::Resolved);
    let res2 =
        custom_channel_act(&state, &notif_sms.to_string(), "resolve", Some(&tok_sms)).await?;
    assert_eq!(res2.result, CustomChannelActionResult::AlreadyResolved);

    // Keep unused import check clean (used via `find_table` / `InteractionProps` / `HashMap` / `Map`)
    let _ = (
        find_table("Incident"),
        InteractionProps::root(),
        HashMap::<String, String>::new(),
        Map::new(),
    );

    Ok(())
}
