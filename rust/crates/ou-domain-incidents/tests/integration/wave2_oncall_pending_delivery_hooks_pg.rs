//! Wave 2 live PostgreSQL + mock-HTTP integration tests for `#16204`:
//! - `policy_runs/user_on_call_pending.rs` (in-flight claim recovery, retry backoff,
//!   non-member/test-page/lifecycle/merge settlement, zero-rule opt-out/fallback, due rules
//!   & repeats, stuck notification settlement within & before 24h lookback).
//! - `live_notifications/{delivery.rs, loading.rs}` & `live_notifications.rs` (Email, SMS,
//!   Call, Expo Push with receipt enqueue & gone-device deactivation, Telegram, WhatsApp,
//!   Slack/Teams/Mattermost DMs, Webhook, CustomChannel, all record kinds & observer/test
//!   pages, setup reminder).
//! - `hooks/oncall/methods_and_runs.rs` (verifiable channels, webhook URL validation,
//!   workspace method provisioning & duplicate guard, cascade delete of `UserNotificationRule`,
//!   `RunHooks` & `PageHooks` transitions & guards).
//! - `policy_runs/execute_pending.rs` (archived/deleted policies, record lifecycle states,
//!   waiting runs, test-page timeout, direct-page completion, retry backoff).

use crate::readiness_pg::without_a_method;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{any, post};
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::metadata::find_table;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::{
    NotPortedWorkspaceMessaging, WorkspaceAccount, WorkspaceMessaging, WorkspaceMessagingRelay,
    WorkspaceType,
};
use ou_db_pg::{
    DbError, DeleteBy, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_domain_incidents::hooks::{
    register_model_hooks, IncidentsHookDeps, ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE,
    ON_CALL_POLICY_REQUIRED_MESSAGE, ON_CALL_TEST_PAGE_STARTED_ELSEWHERE_MESSAGE,
};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::policy_runs::execute_pending::{
    execute_pending_runs, ExecutePendingDeps, POLICY_ARCHIVED_STOPPED_MESSAGE,
};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::policy_runs::user_on_call_pending::{
    atomic_claim_notification_rule, atomic_release_notification_rule_claim,
    execute_pending_user_on_call_logs, run_stuck_notification_check,
    write_notification_status_while_still, UserOnCallPendingDeps,
};
use ou_domain_incidents::state::NotificationDispatcher;
use ou_domain_incidents::twilio::InMemoryTwilioAccounts;
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::messaging_push::{ExpoPushClient, TelegramClient, WhatsAppClient};
use ou_notifications::rules::{
    OnCallRuleClaimInFlight, FALLBACK_CLAIM_KEY, ON_CALL_RULE_CLAIM_CACHE_NAMESPACE,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "wave2-test-secret-0123456789abcdef";

#[derive(Debug, Clone)]
struct CountingMailTransport {
    sent: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl MailTransport for CountingMailTransport {
    fn provider_name(&self) -> &'static str {
        "MockSendGrid"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.sent.fetch_add(1, Ordering::SeqCst);
        Ok(Some("mock-msg-id".to_string()))
    }
}

#[derive(Debug, Clone, Default)]
struct CountingMailTransports {
    sent: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl MailTransports for CountingMailTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(CountingMailTransport {
            sent: Arc::clone(&self.sent),
        }))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(CountingMailTransport {
            sent: Arc::clone(&self.sent),
        })
    }
}

#[derive(Debug)]
struct AllEnterpriseEnabled;

impl EnterpriseFeatures for AllEnterpriseEnabled {
    fn is_feature_active(&self, _feature_key: &str) -> bool {
        true
    }
}

fn build_hooked_service(pool: &PgPool) -> TestResult<Arc<PgService>> {
    build_hooked_service_with(pool, Arc::new(NotPortedWorkspaceMessaging))
}

/// The service, whose hooks reach the project's chats through `channels`.
fn build_hooked_service_with(
    pool: &PgPool,
    channels: Arc<dyn WorkspaceMessaging>,
) -> TestResult<Arc<PgService>> {
    let relay = WorkspaceMessagingRelay::new();
    relay.fill(channels);
    let mut registry = PgHookRegistry::new();
    register_base_model_hooks(&mut registry, &ModelHookDeps::default())?;
    let deps = IncidentsHookDeps::default()
        .with_postgres(pool.clone())
        .with_workspace_messaging(relay);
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

fn build_mail_service(pool: &PgPool) -> (Arc<MailService>, CountingMailTransports) {
    let pg = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(PgEmailStore::new(pg));
    let transports = CountingMailTransports::default();
    let env_reading = ServerEmailEnvironmentReading {
        is_set: true,
        server_type: Some(EmailServerType::Sendgrid),
        settings: Some(ServerEmailSettings {
            email_server_type: Some("Sendgrid".to_string()),
            sendgrid_api_key: Some("SG.test-key".to_string()),
            sendgrid_from_email: Some("noreply@oneuptime.test".to_string()),
            sendgrid_from_name: Some("OneUptime".to_string()),
            ..ServerEmailSettings::default()
        }),
        problems: Vec::new(),
        ignored: Vec::new(),
    };
    let mail = Arc::new(MailService::new(
        store,
        Arc::new(transports.clone()),
        env_reading,
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ));
    (mail, transports)
}

async fn spawn_all_channels_mock_server() -> TestResult<(String, Arc<AtomicUsize>)> {
    let hits = Arc::new(AtomicUsize::new(0));
    let h_wh = Arc::clone(&hits);
    let h_expo = Arc::clone(&hits);
    let h_tg = Arc::clone(&hits);
    let h_wa = Arc::clone(&hits);
    let h_tw = Arc::clone(&hits);
    let h_sl = Arc::clone(&hits);
    let app = Router::new()
        .route(
            "/webhook/ok",
            post(move || {
                let h = Arc::clone(&h_wh);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, "ok")
                }
            }),
        )
        .route(
            "/webhook/fail",
            post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "fail") }),
        )
        .route(
            "/expo/send",
            post(move |Json(payload): Json<Value>| {
                let h = Arc::clone(&h_expo);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    let to = payload
                        .as_array()
                        .and_then(|a| a.first())
                        .and_then(|o| o.get("to"))
                        .and_then(Value::as_str)
                        .or_else(|| payload.get("to").and_then(Value::as_str))
                        .unwrap_or_default();
                    if to.contains("GONE") {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "data": [{
                                    "status": "error",
                                    "message": "device unregistered",
                                    "details": { "error": "DeviceNotRegistered" }
                                }]
                            })),
                        )
                    } else if to.contains("BOOM") {
                        (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({ "errors": [{ "message": "expo outage" }] })),
                        )
                    } else {
                        (
                            StatusCode::OK,
                            Json(json!({ "data": [{ "status": "ok", "id": "ticket-wave2-1" }] })),
                        )
                    }
                }
            }),
        )
        .route(
            "/telegram/{*rest}",
            post(move || {
                let h = Arc::clone(&h_tg);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        Json(json!({ "ok": true, "result": { "message_id": 1 } })),
                    )
                }
            }),
        )
        .route(
            "/whatsapp/{*rest}",
            post(move || {
                let h = Arc::clone(&h_wa);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        Json(json!({ "messages": [{ "id": "wamid.1" }] })),
                    )
                }
            }),
        )
        .route(
            "/twilio/{*rest}",
            post(move || {
                let h = Arc::clone(&h_tw);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::CREATED, Json(json!({ "sid": "SM_WAVE2_1" })))
                }
            }),
        )
        .route(
            "/slack/{*rest}",
            post(move || {
                let h = Arc::clone(&h_sl);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        Json(json!({ "ok": true, "ts": "1.1", "channel": { "id": "D1" } })),
                    )
                }
            }),
        )
        .fallback(any(|| async {
            (StatusCode::OK, Json(json!({ "ok": true })))
        }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((base, hits))
}

struct SeededProject {
    project_id: Uuid,
    user_id: Uuid,
    non_member_id: Uuid,
    policy_id: Uuid,
    esc_rule_id: Uuid,
    inc_created: Uuid,
    inc_acked: Uuid,
    inc_resolved: Uuid,
    inc_sev_id: Uuid,
    alert_created: Uuid,
    alert_sev_id: Uuid,
}

async fn seed_base_project(pool: &PgPool, tag: &str) -> TestResult<SeededProject> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let non_member_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let esc_rule_id = Uuid::new_v4();
    let inc_created = Uuid::new_v4();
    let inc_acked = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let alert_created = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();

    sqlx::query(r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, $2, $3)"#)
        .bind(project_id)
        .bind(format!("W2-{tag}"))
        .bind(format!("w2-{tag}-{}", project_id.simple()))
        .execute(pool)
        .await?;
    for (uid, name) in [(user_id, "Maya Responder"), (non_member_id, "Ex Member")] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", version, name, email, slug) VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(format!("{}-{tag}@ex.com", uid.simple()))
        .bind(format!("u-{}", uid.simple()))
        .execute(pool)
        .await?;
    }
    sqlx::query(r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug) VALUES ($1, 1, $2, 'SRE', $3)"#)
        .bind(team_id)
        .bind(project_id)
        .bind(format!("t-{}", team_id.simple()))
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    sqlx::query(r#"INSERT INTO "OnCallDutyPolicy" ("_id", version, "projectId", name, slug) VALUES ($1, 1, $2, 'Primary', $3)"#)
        .bind(policy_id)
        .bind(project_id)
        .bind(format!("pol-{}", policy_id.simple()))
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", version, "projectId", "onCallDutyPolicyId", name, "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'L1', 1, 5)"#,
    )
    .bind(esc_rule_id)
    .bind(project_id)
    .bind(policy_id)
    .execute(pool)
    .await?;

    for (sid, name, slug, ord, c, a, r) in [
        (inc_created, "Created", "created", 1_i32, true, false, false),
        (
            inc_acked,
            "Acknowledged",
            "acked",
            2_i32,
            false,
            true,
            false,
        ),
        (
            inc_resolved,
            "Resolved",
            "resolved",
            3_i32,
            false,
            false,
            true,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, $6, $7, $8)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .bind(ord)
        .bind(c)
        .bind(a)
        .bind(r)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order")
           VALUES ($1, 1, $2, 'Sev 1', 'sev-1', '#ef4444', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", version, "projectId", name, color, "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Triggered', '#ef4444', 1, TRUE)"#,
    )
    .bind(alert_created)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", version, "projectId", name, slug, color, "order")
           VALUES ($1, 1, $2, 'Crit', 'crit', '#ef4444', 1)"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    Ok(SeededProject {
        project_id,
        user_id,
        non_member_id,
        policy_id,
        esc_rule_id,
        inc_created,
        inc_acked,
        inc_resolved,
        inc_sev_id,
        alert_created,
        alert_sev_id,
    })
}

fn loopback_ssrf() -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
        ..SsrfPolicy::default()
    }
}

// ============================================================================
// 1. policy_runs/user_on_call_pending.rs
// ============================================================================

#[tokio::test]
async fn user_on_call_pending_all_lifecycle_merge_claim_fallback_and_stuck_paths_pg() -> TestResult
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seed = seed_base_project(&pool, "uocp").await?;
    let service = build_hooked_service(&pool)?;
    let cache = Arc::new(LocalCacheBackend::new(256));
    let (mock_base, hits) = spawn_all_channels_mock_server().await?;
    let dispatcher = LiveNotificationDispatcher::new(
        pool.clone(),
        None,
        Arc::new(InMemoryTwilioAccounts::new()),
        SECRET,
        None,
    )
    .with_webhook_ssrf_policy(loopback_ssrf())
    .with_cache(cache.clone())
    .with_public_base_url("https://oneuptime.test")
    .with_signing_key(SECRET);

    let now = Utc::now();

    // Seed Incidents (open, acked, resolved), Alert, IncidentEpisode, AlertEpisode
    let inc_open = Uuid::new_v4();
    // An answered page acknowledges its incident: the pages of the open one go on.
    let inc_answered = Uuid::new_v4();
    let inc_acked = Uuid::new_v4();
    let inc_resolved = Uuid::new_v4();
    let alert_open = Uuid::new_v4();
    let ie_open = Uuid::new_v4();
    let ae_open = Uuid::new_v4();
    for (id, slug, st) in [
        (inc_open, "inc-open", seed.inc_created),
        (inc_answered, "inc-answered", seed.inc_created),
        (inc_acked, "inc-acked", seed.inc_acked),
        (inc_resolved, "inc-res", seed.inc_resolved),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix")
               VALUES ($1, 1, $2, 'Prod Incident', $3, $4, $5, 1, '#1')"#,
        )
        .bind(id)
        .bind(seed.project_id)
        .bind(slug)
        .bind(st)
        .bind(seed.inc_sev_id)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", version, "projectId", title, "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, 'Alert Fire', $3, $4, 1, '#1')"#,
    )
    .bind(alert_open)
    .bind(seed.project_id)
    .bind(seed.alert_created)
    .bind(seed.alert_sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", version, "projectId", title, "currentIncidentStateId", "incidentSeverityId", "episodeNumber", "episodeNumberWithPrefix")
           VALUES ($1, 1, $2, 'IE Fire', $3, $4, 1, 'IE-1')"#,
    )
    .bind(ie_open)
    .bind(seed.project_id)
    .bind(seed.inc_created)
    .bind(seed.inc_sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", version, "projectId", title, "currentAlertStateId", "alertSeverityId", "episodeNumber", "episodeNumberWithPrefix")
           VALUES ($1, 1, $2, 'AE Fire', $3, $4, 1, 'AE-1')"#,
    )
    .bind(ae_open)
    .bind(seed.project_id)
    .bind(seed.alert_created)
    .bind(seed.alert_sev_id)
    .execute(&pool)
    .await?;

    // Helper to create ExecutionLog + ExecutionLogTimeline + UserOnCallLog
    let insert_page = |pool: PgPool,
                       uid: Uuid,
                       status: &'static str,
                       event_type: &'static str,
                       inc: Option<Uuid>,
                       alt: Option<Uuid>,
                       ie: Option<Uuid>,
                       ae: Option<Uuid>,
                       merged_into: Option<Uuid>,
                       executed: Value,
                       created_at: chrono::DateTime<Utc>,
                       page_again: i32| async move {
        let run_id = Uuid::new_v4();
        let tl_id = Uuid::new_v4();
        let ulog_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
               ("_id", version, "projectId", "onCallDutyPolicyId", status, "statusMessage", "userNotificationEventType",
                "triggeredByIncidentId", "triggeredByAlertId", "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId",
                "onCallPolicyExecutionRepeatCount", "pageAgainNumber", "isObserverPage", "scheduleGapRetryCount", "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, 'Executing', 'Paging', $4, $5, $6, $7, $8, 1, $9, FALSE, 0, FALSE)"#,
        )
        .bind(run_id)
        .bind(seed.project_id)
        .bind(seed.policy_id)
        .bind(event_type)
        .bind(inc)
        .bind(alt)
        .bind(ie)
        .bind(ae)
        .bind(page_again)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
               ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyEscalationRuleId", "userNotificationEventType", status, "statusMessage", "isAcknowledged", "isNextInRotation", "alertSentToUserId")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Executing', 'Sending', FALSE, FALSE, $7)"#,
        )
        .bind(tl_id)
        .bind(seed.project_id)
        .bind(seed.policy_id)
        .bind(run_id)
        .bind(seed.esc_rule_id)
        .bind(event_type)
        .bind(uid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserOnCallLog"
               ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "onCallDutyPolicyEscalationRuleId",
                "userId", "userNotificationEventType", status, "statusMessage",
                "triggeredByIncidentId", "triggeredByAlertId", "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId",
                "mergedIntoUserOnCallLogId", "executedNotificationRules", "createdAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 'Pending', $10, $11, $12, $13, $14, $15, $16)"#,
        )
        .bind(ulog_id)
        .bind(seed.project_id)
        .bind(seed.policy_id)
        .bind(run_id)
        .bind(tl_id)
        .bind(seed.esc_rule_id)
        .bind(uid)
        .bind(event_type)
        .bind(status)
        .bind(inc)
        .bind(alt)
        .bind(ie)
        .bind(ae)
        .bind(merged_into)
        .bind(executed)
        .bind(created_at)
        .execute(&pool)
        .await?;
        Ok::<(Uuid, Uuid, Uuid), sqlx::Error>((run_id, tl_id, ulog_id))
    };

    // Seed verified UserWebhook for seed.user_id pointing at mock server
    let wh_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserWebhook" ("_id", version, "projectId", "userId", name, "webhookUrl")
           VALUES ($1, 1, $2, $3, 'Pager WH', $4)"#,
    )
    .bind(wh_id)
    .bind(seed.project_id)
    .bind(seed.user_id)
    .bind(format!("{mock_base}/webhook/ok"))
    .execute(&pool)
    .await?;

    // 1. Non-member -> Completed
    let (_, _, log_non_member) = insert_page(
        pool.clone(),
        seed.non_member_id,
        "Executing",
        "Incident Created",
        Some(inc_open),
        None,
        None,
        None,
        None,
        json!({}),
        now - ChronoDuration::minutes(2),
        0,
    )
    .await?;
    // 2. Test Page -> Completed
    let (_, _, log_test) = insert_page(
        pool.clone(),
        seed.user_id,
        "Executing",
        "Test Page",
        Some(inc_open),
        None,
        None,
        None,
        None,
        json!({}),
        now - ChronoDuration::minutes(2),
        0,
    )
    .await?;
    // 3. Missing record ref -> Completed
    let (_, _, log_no_rec) = insert_page(
        pool.clone(),
        seed.user_id,
        "Executing",
        "Incident Created",
        None,
        None,
        None,
        None,
        None,
        json!({}),
        now - ChronoDuration::minutes(2),
        0,
    )
    .await?;
    // 4. Resolved incident -> Completed
    let (_, _, log_resolved) = insert_page(
        pool.clone(),
        seed.user_id,
        "Executing",
        "Incident Created",
        Some(inc_resolved),
        None,
        None,
        None,
        None,
        json!({}),
        now - ChronoDuration::minutes(2),
        0,
    )
    .await?;
    // 5. Acknowledged incident (normal) -> Completed
    let (_, _, log_acked) = insert_page(
        pool.clone(),
        seed.user_id,
        "Executing",
        "Incident Created",
        Some(inc_acked),
        None,
        None,
        None,
        None,
        json!({}),
        now - ChronoDuration::minutes(2),
        0,
    )
    .await?;
    // 6. Retry backoff skipped
    let (_, _, log_backoff) = insert_page(
        pool.clone(),
        seed.user_id,
        "Executing",
        "Incident Created",
        Some(inc_open),
        None,
        None,
        None,
        None,
        json!({}),
        now - ChronoDuration::minutes(2),
        0,
    )
    .await?;
    cache
        .set(
            &format!("on-call-user-log-failures-{log_backoff}"),
            json!({
                "failedTries": 2,
                "firstFailedAt": now.timestamp_millis() - 10_000,
                "lastFailedAt": now.timestamp_millis() - 5_000,
                "retryAt": now.timestamp_millis() + 300_000,
                "lastError": "temp"
            })
            .to_string(),
            Duration::from_secs(600),
        )
        .await?;

    // 7. Merged pages: (a) cover still Executing -> Waits; (b) cover Acknowledged -> Answered; (c) cover Completed -> TakesOver
    let (_, _, cover_exec) = insert_page(
        pool.clone(),
        seed.user_id,
        "Executing",
        "Incident Created",
        Some(inc_open),
        None,
        None,
        None,
        None,
        json!({}),
        now - ChronoDuration::minutes(2),
        0,
    )
    .await?;
    let (_, _, merged_waits) = insert_page(
        pool.clone(),
        seed.user_id,
        "Already Paged",
        "Incident Created",
        Some(inc_open),
        None,
        None,
        None,
        Some(cover_exec),
        json!({}),
        now - ChronoDuration::minutes(1),
        0,
    )
    .await?;

    let (_, _, cover_acked) = insert_page(
        pool.clone(),
        seed.user_id,
        "Completed",
        "Incident Created",
        Some(inc_answered),
        None,
        None,
        None,
        None,
        json!({}),
        now - ChronoDuration::minutes(2),
        0,
    )
    .await?;
    sqlx::query(r#"UPDATE "UserOnCallLog" SET "acknowledgedAt" = NOW() WHERE "_id" = $1"#)
        .bind(cover_acked)
        .execute(&pool)
        .await?;
    let (_, tl_merged_acked, merged_acked) = insert_page(
        pool.clone(),
        seed.user_id,
        "Already Paged",
        "Incident Created",
        Some(inc_answered),
        None,
        None,
        None,
        Some(cover_acked),
        json!({}),
        now - ChronoDuration::minutes(1),
        0,
    )
    .await?;

    let (cover_done_run, _, cover_done) = insert_page(
        pool.clone(),
        seed.user_id,
        "Completed",
        "Incident Created",
        Some(inc_open),
        None,
        None,
        None,
        None,
        json!({ "r-done": now.timestamp_millis() }),
        now - ChronoDuration::minutes(2),
        0,
    )
    .await?;
    sqlx::query(r#"UPDATE "OnCallDutyPolicyExecutionLog" SET status = 'Execution Completed' WHERE "_id" = $1"#)
        .bind(cover_done_run)
        .execute(&pool)
        .await?;
    let (_, _, merged_takeover) = insert_page(
        pool.clone(),
        seed.user_id,
        "Already Paged",
        "Incident Created",
        Some(inc_open),
        None,
        None,
        None,
        Some(cover_done),
        json!({}),
        now - ChronoDuration::minutes(1),
        0,
    )
    .await?;

    // 8. In-flight stale claim recovery (owed: false, old timestamp, no timeline -> GivenBack!)
    let stale_ts = (now - ChronoDuration::minutes(10)).to_rfc3339();
    let stale_ms = (now - ChronoDuration::minutes(10)).timestamp_millis();
    let (_, _, log_stale_claim) = insert_page(
        pool.clone(),
        seed.user_id,
        "Executing",
        "Incident Created",
        Some(inc_open),
        None,
        None,
        None,
        None,
        json!({ FALLBACK_CLAIM_KEY: stale_ts }),
        now - ChronoDuration::minutes(15),
        0,
    )
    .await?;
    cache
        .set(
            &format!("{ON_CALL_RULE_CLAIM_CACHE_NAMESPACE}-{log_stale_claim}"),
            serde_json::to_string(&OnCallRuleClaimInFlight {
                claim_key: FALLBACK_CLAIM_KEY.to_string(),
                rule_id: String::new(),
                claimed_at_ms: stale_ms,
                owed: false,
            })?,
            Duration::from_secs(600),
        )
        .await?;

    // 9. Atomic claim & release direct verification
    assert!(atomic_claim_notification_rule(&pool, log_stale_claim, "custom-key", &stale_ts).await?);
    assert!(
        !atomic_claim_notification_rule(&pool, log_stale_claim, "custom-key", &stale_ts).await?
    );
    assert!(
        atomic_release_notification_rule_claim(&pool, log_stale_claim, "custom-key", &stale_ts)
            .await?
    );

    // 10. Alert (opt-out rule) -> Completed + timeline Skipped!
    let optout_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule"
           ("_id", version, "projectId", "userId", "ruleType", "alertSeverityId", "notifyAfterMinutes", "repeatEveryMinutes", "pushNotificationLevel", "isOptOut")
           VALUES ($1, 1, $2, $3, 'When alert on-call policy is executed', $4, 0, 0, 'Critical', TRUE)"#,
    )
    .bind(optout_rule)
    .bind(seed.project_id)
    .bind(seed.user_id)
    .bind(seed.alert_sev_id)
    .execute(&pool)
    .await?;
    let (_, tl_alert_optout, log_alert_optout) = insert_page(
        pool.clone(),
        seed.user_id,
        "Executing",
        "Alert Created",
        None,
        Some(alert_open),
        None,
        None,
        None,
        json!({}),
        now - ChronoDuration::minutes(2),
        0,
    )
    .await?;

    // 11. IncidentEpisode with due rule (notifyAfterMinutes=0 -> Webhook) + future rule (notifyAfterMinutes=60)
    let due_rule = Uuid::new_v4();
    let future_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule"
           ("_id", version, "projectId", "userId", "ruleType", "incidentSeverityId", "userWebhookId", "notifyAfterMinutes", "repeatEveryMinutes", "pushNotificationLevel", "isOptOut")
           VALUES ($1, 1, $2, $3, 'When incident episode on-call policy is executed', $4, $5, 0, 0, 'Critical', FALSE),
                  ($6, 1, $2, $3, 'When incident episode on-call policy is executed', $4, $5, 60, 0, 'Critical', FALSE)"#,
    )
    .bind(due_rule)
    .bind(seed.project_id)
    .bind(seed.user_id)
    .bind(seed.inc_sev_id)
    .bind(wh_id)
    .bind(future_rule)
    .execute(&pool)
    .await?;
    let (_, _, log_ie_rules) = insert_page(
        pool.clone(),
        seed.user_id,
        "Executing",
        "Incident Episode Created",
        None,
        None,
        Some(ie_open),
        None,
        None,
        json!({}),
        now - ChronoDuration::minutes(2),
        0,
    )
    .await?;

    // 12. AlertEpisode zero-rule fallback (dispatches via verified Webhook -> Completed!)
    let (_, _, log_ae_fb) = insert_page(
        pool.clone(),
        seed.user_id,
        "Executing",
        "Alert Episode Created",
        None,
        None,
        None,
        Some(ae_open),
        None,
        json!({}),
        now - ChronoDuration::minutes(2),
        0,
    )
    .await?;

    // Execute pending user on-call logs!
    let deps = UserOnCallPendingDeps {
        pool: &pool,
        service: &service,
        cache: cache.as_ref(),
        dispatcher: &dispatcher,
    };
    assert!(format!("{deps:?}").contains("UserOnCallPendingDeps"));
    let report = execute_pending_user_on_call_logs(deps, now, &|| false).await?;
    on_their_way::finish().await;
    assert!(report.processed() >= 6, "report={report:?}");
    assert!(report.completed >= 5, "report={report:?}");
    assert!(report.merged_settled >= 2, "report={report:?}");
    assert!(report.claims_recovered >= 1, "report={report:?}");
    assert!(report.rules_dispatched >= 2, "report={report:?}");
    assert!(hits.load(Ordering::SeqCst) >= 2);

    // Verify statuses in Postgres
    for (id, expected) in [
        (log_non_member, "Completed"),
        (log_test, "Completed"),
        (log_no_rec, "Completed"),
        (log_resolved, "Completed"),
        (log_acked, "Completed"),
        (log_backoff, "Executing"),
        (merged_waits, "Already Paged"),
        (merged_acked, "Completed"),
        (log_alert_optout, "Completed"),
        (log_ie_rules, "Executing"),
        (log_ae_fb, "Completed"),
    ] {
        let st: String =
            sqlx::query_scalar(r#"SELECT status FROM "UserOnCallLog" WHERE "_id" = $1"#)
                .bind(id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(st, expected, "log_id={id}");
    }
    let tl_acked_st: String = sqlx::query_scalar(
        r#"SELECT status FROM "OnCallDutyPolicyExecutionLogTimeline" WHERE "_id" = $1"#,
    )
    .bind(tl_merged_acked)
    .fetch_one(&pool)
    .await?;
    assert_eq!(tl_acked_st, "Successfully Acknowledged");
    let tl_optout_st: String = sqlx::query_scalar(
        r#"SELECT status FROM "OnCallDutyPolicyExecutionLogTimeline" WHERE "_id" = $1"#,
    )
    .bind(tl_alert_optout)
    .fetch_one(&pool)
    .await?;
    assert_eq!(tl_optout_st, "Skipped");
    let takeover_merged: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "mergedIntoUserOnCallLogId" FROM "UserOnCallLog" WHERE "_id" = $1"#,
    )
    .bind(merged_takeover)
    .fetch_one(&pool)
    .await?;
    // The page it was left to had sent all there is: it ends without a word, and says whose it was.
    assert_eq!(takeover_merged, Some(cover_done));

    // 13. Fallback disabled on project -> Error
    sqlx::query(
        r#"UPDATE "Project" SET "disableOnCallNotificationFallback" = TRUE WHERE "_id" = $1"#,
    )
    .bind(seed.project_id)
    .execute(&pool)
    .await?;
    let (_, _, log_no_fb) = insert_page(
        pool.clone(),
        seed.user_id,
        "Executing",
        "Alert Episode Created",
        None,
        None,
        None,
        Some(ae_open),
        None,
        json!({}),
        now - ChronoDuration::minutes(2),
        0,
    )
    .await?;
    let rep_fb = execute_pending_user_on_call_logs(
        UserOnCallPendingDeps {
            pool: &pool,
            service: &service,
            cache: cache.as_ref(),
            dispatcher: &dispatcher,
        },
        now,
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    assert!(rep_fb.failed >= 1);
    let no_fb_st: String =
        sqlx::query_scalar(r#"SELECT status FROM "UserOnCallLog" WHERE "_id" = $1"#)
            .bind(log_no_fb)
            .fetch_one(&pool)
            .await?;
    assert_eq!(no_fb_st, "Error");

    // 14. Stuck notification settlement (within 24h lookback via PgService + before 24h lookback via bulk SQL + already-moved-on)
    let (run_st, tl_st, ulog_st) = insert_page(
        pool.clone(),
        seed.user_id,
        "Completed",
        "Incident Created",
        Some(inc_open),
        None,
        None,
        None,
        None,
        json!({}),
        now - ChronoDuration::hours(48),
        0,
    )
    .await?;
    let stuck_within = Uuid::new_v4();
    let stuck_before = Uuid::new_v4();
    let already_sent = Uuid::new_v4();
    for (tid, st, created_at) in [
        (
            stuck_within,
            "Sending",
            now - ChronoDuration::minutes(25 * 60 + 30),
        ),
        (stuck_before, "Sending", now - ChronoDuration::hours(36)),
        (already_sent, "Sent", now - ChronoDuration::minutes(30)),
    ] {
        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline"
               ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userNotificationLogId", "userId", "userNotificationEventType", status, "statusMessage", "createdAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Incident Created', $8, 'sending', $9)"#,
        )
        .bind(tid)
        .bind(seed.project_id)
        .bind(seed.policy_id)
        .bind(run_st)
        .bind(tl_st)
        .bind(ulog_st)
        .bind(seed.user_id)
        .bind(st)
        .bind(created_at)
        .execute(&pool)
        .await?;
    }
    assert!(
        !write_notification_status_while_still(
            &service,
            already_sent,
            &["Sending"],
            "Error",
            "stuck"
        )
        .await?
    );
    assert!(
        !write_notification_status_while_still(
            &service,
            Uuid::new_v4(),
            &["Sending"],
            "Error",
            "stuck"
        )
        .await?
    );
    let stuck_run = run_stuck_notification_check(&service, &pool, now).await?;
    assert_eq!(stuck_run.within_the_look_back.settled, 1);
    assert_eq!(stuck_run.before_the_look_back.settled, 1);
    assert_eq!(stuck_run.settled(), 2);

    Ok(())
}

// ============================================================================
// 2. live_notifications/{delivery.rs, loading.rs} & live_notifications.rs
// ============================================================================

#[tokio::test]
async fn live_notifications_all_channels_and_record_kinds_delivery_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seed = seed_base_project(&pool, "ln").await?;
    let (mock_base, hits) = spawn_all_channels_mock_server().await?;
    let (mail_service, mail_transport) = build_mail_service(&pool);
    let cache = Arc::new(LocalCacheBackend::new(256));

    let env = EnvSource::from_pairs([
        ("GLOBAL_TWILIO_ACCOUNT_SID", "AC_WAVE2"),
        ("GLOBAL_TWILIO_AUTH_TOKEN", "tw-tok-wave2"),
        ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550001111"),
        ("TELEGRAM_BOT_TOKEN", "tg-bot-token"),
        ("TELEGRAM_API_BASE_URL", &format!("{mock_base}/telegram")),
        ("WHATSAPP_ACCESS_TOKEN", "wa-token"),
        ("WHATSAPP_PHONE_NUMBER_ID", "123456789"),
        ("WHATSAPP_API_BASE_URL", &format!("{mock_base}/whatsapp")),
        ("ENCRYPTION_SECRET", SECRET),
    ]);

    let dispatcher = LiveNotificationDispatcher::new(
        pool.clone(),
        Some(Arc::clone(&mail_service)),
        Arc::new(InMemoryTwilioAccounts::new()),
        SECRET,
        None,
    )
    .with_env(env)
    .with_cache(cache.clone())
    .with_enterprise_features(Arc::new(AllEnterpriseEnabled))
    .with_workspace_messaging(Arc::new(NotPortedWorkspaceMessaging))
    .with_webhook_ssrf_policy(loopback_ssrf())
    .with_expo_push_client(ExpoPushClient::new(
        format!("{mock_base}/expo/send"),
        format!("{mock_base}/expo/receipts"),
        None,
    ))
    .with_telegram_client(TelegramClient::new(format!("{mock_base}/telegram")))
    .with_whatsapp_client(WhatsAppClient::new(format!("{mock_base}/whatsapp")))
    .with_slack_client(SlackClient::new(format!("{mock_base}/slack"), false))
    .with_teams_client(MicrosoftTeamsClient::new(
        MicrosoftTeamsCloud::Commercial,
        false,
    ))
    .with_twilio_base_url(format!("{mock_base}/twilio"))
    .with_public_base_url("https://oneuptime.test")
    .with_signing_key(SECRET);
    assert!(format!("{dispatcher:?}").contains("LiveNotificationDispatcher"));

    // Seed verified contact methods across ALL channels for seed.user_id
    let email_id = Uuid::new_v4();
    let sms_id = Uuid::new_v4();
    let call_id = Uuid::new_v4();
    let push_ok_id = Uuid::new_v4();
    let push_gone_id = Uuid::new_v4();
    let push_boom_id = Uuid::new_v4();
    let tg_id = Uuid::new_v4();
    let wa_id = Uuid::new_v4();
    let wh_id = Uuid::new_v4();
    let cc_id = Uuid::new_v4();
    let slack_id = Uuid::new_v4();
    let teams_id = Uuid::new_v4();
    let mm_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", version, "projectId", "userId", email, "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
           VALUES ($1, 1, $2, $3, 'maya@oneuptime.test', TRUE, FALSE, '000000', 0)"#,
    )
    .bind(email_id).bind(seed.project_id).bind(seed.user_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "UserSMS" ("_id", version, "projectId", "userId", phone, "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
           VALUES ($1, 1, $2, $3, '+15551234567', TRUE, FALSE, '000000', 0)"#,
    )
    .bind(sms_id).bind(seed.project_id).bind(seed.user_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "UserCall" ("_id", version, "projectId", "userId", phone, "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
           VALUES ($1, 1, $2, $3, '+15551234567', TRUE, FALSE, '000000', 0)"#,
    )
    .bind(call_id).bind(seed.project_id).bind(seed.user_id).execute(&pool).await?;
    for (pid, tok, dev_name) in [
        (push_ok_id, "ExponentPushToken[WAVE2_OK]", "iPhone Ok"),
        (push_gone_id, "ExponentPushToken[WAVE2_GONE]", "iPhone Gone"),
        (push_boom_id, "ExponentPushToken[WAVE2_BOOM]", "iPhone Boom"),
    ] {
        sqlx::query(
            r#"INSERT INTO "UserPush" ("_id", version, "projectId", "userId", "deviceToken", "deviceType", "deviceName", "isVerified", "isCriticalAlertEnabled", "criticalAlertSound", "criticalAlertVolume")
               VALUES ($1, 1, $2, $3, $4, 'iOS', $5, TRUE, TRUE, 'alarm', 80)"#,
        )
        .bind(pid).bind(seed.project_id).bind(seed.user_id).bind(tok).bind(dev_name).execute(&pool).await?;
    }
    sqlx::query(
        r#"INSERT INTO "UserTelegram" ("_id", version, "projectId", "userId", "telegramChatId", "isVerified", "verificationCode")
           VALUES ($1, 1, $2, $3, '987654321', TRUE, 'tok')"#,
    )
    .bind(tg_id).bind(seed.project_id).bind(seed.user_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "UserWhatsApp" ("_id", version, "projectId", "userId", phone, "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
           VALUES ($1, 1, $2, $3, '+15551234567', TRUE, FALSE, '000000', 0)"#,
    )
    .bind(wa_id).bind(seed.project_id).bind(seed.user_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "UserWebhook" ("_id", version, "projectId", "userId", name, "webhookUrl")
           VALUES ($1, 1, $2, $3, 'My WH', $4)"#,
    )
    .bind(wh_id)
    .bind(seed.project_id)
    .bind(seed.user_id)
    .bind(format!("{mock_base}/webhook/ok"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" ("_id", version, name, transport, "webhookUrl", secret, "mqttRetain")
           VALUES ($1, 1, 'Pager Bridge', 'Webhook', $2, 'cc-sec', FALSE)"#,
    )
    .bind(cc_id).bind(format!("{mock_base}/webhook/ok")).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "UserSlack" ("_id", version, "projectId", "userId", "slackUserId", "isVerified")
           VALUES ($1, 1, $2, $3, 'U_SLK_1', TRUE)"#,
    )
    .bind(slack_id).bind(seed.project_id).bind(seed.user_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "UserMicrosoftTeams" ("_id", version, "projectId", "userId", "microsoftTeamsUserId", "isVerified")
           VALUES ($1, 1, $2, $3, 'U_TMS_1', TRUE)"#,
    )
    .bind(teams_id).bind(seed.project_id).bind(seed.user_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "UserMattermost" ("_id", version, "projectId", "userId", "mattermostUserId", "isVerified")
           VALUES ($1, 1, $2, $3, 'U_MM_1', TRUE)"#,
    )
    .bind(mm_id).bind(seed.project_id).bind(seed.user_id).execute(&pool).await?;

    // Seed immediate rules for Incident covering ALL channels!
    for (col, id_val) in [
        ("userEmailId", email_id),
        ("userSmsId", sms_id),
        ("userCallId", call_id),
        ("userPushId", push_ok_id),
        ("userPushId", push_gone_id),
        ("userPushId", push_boom_id),
        ("userTelegramId", tg_id),
        ("userWhatsAppId", wa_id),
        ("userWebhookId", wh_id),
        ("customNotificationChannelId", cc_id),
        ("userSlackId", slack_id),
        ("userMicrosoftTeamsId", teams_id),
        ("userMattermostId", mm_id),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "UserNotificationRule"
               ("_id", version, "projectId", "userId", "ruleType", "incidentSeverityId", "{col}", "notifyAfterMinutes", "repeatEveryMinutes", "pushNotificationLevel", "isOptOut")
               VALUES ($1, 1, $2, $3, 'When incident on-call policy is executed', $4, $5, 0, 0, 'Critical', FALSE)"#
        )))
        .bind(Uuid::new_v4())
        .bind(seed.project_id)
        .bind(seed.user_id)
        .bind(seed.inc_sev_id)
        .bind(id_val)
        .execute(&pool)
        .await?;
    }

    // Seed Incident, Alert, IncidentEpisode, AlertEpisode
    let inc_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let ie_id = Uuid::new_v4();
    let ae_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, description, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix")
           VALUES ($1, 1, $2, 'Checkout Outage', 'checkout-outage', '500s everywhere', $3, $4, 42, 'INC-42')"#,
    )
    .bind(inc_id).bind(seed.project_id).bind(seed.inc_created).bind(seed.inc_sev_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", version, "projectId", title, description, "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
           VALUES ($1, 1, $2, 'CPU Spike', '99%', $3, $4, 7, 'ALT-7')"#,
    )
    .bind(alert_id).bind(seed.project_id).bind(seed.alert_created).bind(seed.alert_sev_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", version, "projectId", title, "currentIncidentStateId", "incidentSeverityId", "episodeNumber", "episodeNumberWithPrefix")
           VALUES ($1, 1, $2, 'Inc Storm', $3, $4, 2, 'IE-2')"#,
    )
    .bind(ie_id).bind(seed.project_id).bind(seed.inc_created).bind(seed.inc_sev_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", version, "projectId", title, "currentAlertStateId", "alertSeverityId", "episodeNumber", "episodeNumberWithPrefix")
           VALUES ($1, 1, $2, 'Alert Storm', $3, $4, 3, 'AE-3')"#,
    )
    .bind(ae_id).bind(seed.project_id).bind(seed.alert_created).bind(seed.alert_sev_id).execute(&pool).await?;

    // Dispatch Incident (normal with pageMessage + pageAgainNumber), Alert, IncidentEpisode, AlertEpisode, Observer, TestPage!
    for (ev_type, i_opt, a_opt, ie_opt, ae_opt, is_obs, page_again, page_msg) in [
        (
            "Incident Created",
            Some(inc_id),
            None,
            None,
            None,
            false,
            1_i32,
            Some("Urgent failover"),
        ),
        (
            "Incident Created",
            Some(inc_id),
            None,
            None,
            None,
            true,
            0_i32,
            None,
        ),
        (
            "Alert Created",
            None,
            Some(alert_id),
            None,
            None,
            false,
            0_i32,
            None,
        ),
        (
            "Incident Episode Created",
            None,
            None,
            Some(ie_id),
            None,
            false,
            0_i32,
            None,
        ),
        (
            "Alert Episode Created",
            None,
            None,
            None,
            Some(ae_id),
            false,
            0_i32,
            None,
        ),
        ("Test Page", None, None, None, None, false, 0_i32, None),
    ] {
        let run_id = Uuid::new_v4();
        let tl_id = Uuid::new_v4();
        let ulog_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
               ("_id", version, "projectId", "onCallDutyPolicyId", status, "statusMessage", "userNotificationEventType",
                "triggeredByIncidentId", "triggeredByAlertId", "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId",
                "triggeredByUserId", "pageMessage", "pageAgainNumber", "isObserverPage",
                "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount", "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, 'Executing', 'Paging', $4, $5, $6, $7, $8, $9, $10, $11, $12, 1, 0, FALSE)"#,
        )
        .bind(run_id).bind(seed.project_id).bind(seed.policy_id).bind(ev_type)
        .bind(i_opt).bind(a_opt).bind(ie_opt).bind(ae_opt)
        .bind(Some(seed.user_id)).bind(page_msg).bind(page_again).bind(is_obs)
        .execute(&pool).await?;
        if ev_type == "Test Page" {
            sqlx::query(
                r#"UPDATE "OnCallDutyPolicyExecutionLog"
                   SET "testPageRecordKind" = 'Incident', "testPageSeverityId" = $2
                   WHERE "_id" = $1"#,
            )
            .bind(run_id)
            .bind(seed.inc_sev_id)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
               ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyEscalationRuleId", "userNotificationEventType", status, "statusMessage", "isAcknowledged", "isNextInRotation", "alertSentToUserId")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Executing', 'Sending', FALSE, FALSE, $7)"#,
        )
        .bind(tl_id).bind(seed.project_id).bind(seed.policy_id).bind(run_id).bind(seed.esc_rule_id).bind(ev_type).bind(seed.user_id)
        .execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "UserOnCallLog"
               ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "onCallDutyPolicyEscalationRuleId",
                "userId", "userNotificationEventType", status, "statusMessage",
                "triggeredByIncidentId", "triggeredByAlertId", "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'Scheduled', 'Queued', $9, $10, $11, $12)"#,
        )
        .bind(ulog_id).bind(seed.project_id).bind(seed.policy_id).bind(run_id).bind(tl_id).bind(seed.esc_rule_id)
        .bind(seed.user_id).bind(ev_type).bind(i_opt).bind(a_opt).bind(ie_opt).bind(ae_opt)
        .execute(&pool).await?;

        let sent = dispatcher
            .dispatch_page(
                &seed.project_id.to_string(),
                &run_id.to_string(),
                &seed.user_id.to_string(),
                "Checkout Outage",
            )
            .await?;
        on_their_way::finish().await;
        assert!(sent, "expected delivery for {ev_type} (observer={is_obs})");
    }

    // Verify gone Expo device was deactivated, PushNotificationLog rows written, Email sent, HTTP mocks hit!
    let gone_verified: bool =
        sqlx::query_scalar(r#"SELECT "isVerified" FROM "UserPush" WHERE "_id" = $1"#)
            .bind(push_gone_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        !gone_verified,
        "DeviceNotRegistered push device should be deactivated"
    );
    assert!(mail_transport.sent.load(Ordering::SeqCst) >= 4);
    assert!(hits.load(Ordering::SeqCst) >= 5);

    // A setup reminder goes to the address of the person, and to none that is no address.
    let project_id = seed.project_id.to_string();
    let person = without_a_method(seed.user_id, "oncall@example.com");
    dispatcher
        .dispatch_setup_reminder(&project_id, &person)
        .await?;
    let nowhere = without_a_method(seed.user_id, "nowhere");
    let refused = dispatcher.dispatch_setup_reminder(&project_id, &nowhere);
    assert!(refused.await.is_err());

    Ok(())
}

/// What a person's own webhook received: each post's `X-OneUptime-Event` header and its body.
type WebhookPosts = Arc<Mutex<Vec<(String, Value)>>>;

async fn recording_webhook() -> TestResult<(String, WebhookPosts)> {
    let posts = WebhookPosts::default();
    let kept = Arc::clone(&posts);
    let app = Router::new().route(
        "/pages",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let event = headers
                .get("x-oneuptime-event")
                .and_then(|event| event.to_str().ok())
                .unwrap_or_default();
            kept.lock().push((event.to_string(), body));
            async { StatusCode::OK }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}/pages", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((address, posts))
}

/// A page sent to a person's own webhook has the event and the fields its docs show, with the
/// record it is about as the project has it, for each kind of record.
#[tokio::test]
async fn a_persons_own_webhook_receives_the_documented_page_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seed = seed_base_project(&pool, "documented").await?;
    let (address, posts) = recording_webhook().await?;
    let [incident, alert, incident_episode, alert_episode] = [(); 4].map(|()| Uuid::new_v4());
    let (project, person, policy) = (seed.project_id, seed.user_id, seed.policy_id);
    let (state, severity) = (seed.inc_created, seed.inc_sev_id);
    let (alert_state, alert_severity) = (seed.alert_created, seed.alert_sev_id);
    // The webhook is all she has, so every page goes to it.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserWebhook" (version, "projectId", "userId", name, "webhookUrl")
           VALUES (1, '{project}', '{person}', 'Phone bridge', '{address}');
           INSERT INTO "Incident" ("_id", version, "projectId", title, slug, description, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix")
           VALUES ('{incident}', 1, '{project}', 'Checkout is down', 'checkout', 'No answer for 5 minutes', '{state}', '{severity}', 42, 'INC-42');
           INSERT INTO "Alert" ("_id", version, "projectId", title, description, "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
           VALUES ('{alert}', 1, '{project}', 'CPU above 90%', 'Host web-1', '{alert_state}', '{alert_severity}', 7, 'ALT-7');
           INSERT INTO "IncidentEpisode" ("_id", version, "projectId", title, "currentIncidentStateId", "incidentSeverityId", "episodeNumber")
           VALUES ('{incident_episode}', 1, '{project}', 'Payments fail', '{state}', '{severity}', 2);
           INSERT INTO "AlertEpisode" ("_id", version, "projectId", title, "currentAlertStateId", "alertSeverityId", "episodeNumber", "episodeNumberWithPrefix")
           VALUES ('{alert_episode}', 1, '{project}', 'Slow queries', '{alert_state}', '{alert_severity}', 3, 'AE-3');"#
    )))
    .execute(&pool)
    .await?;
    let dispatcher = LiveNotificationDispatcher::new(
        pool.clone(),
        None,
        Arc::new(InMemoryTwilioAccounts::new()),
        SECRET,
        None,
    )
    .with_webhook_ssrf_policy(loopback_ssrf())
    .with_public_base_url("https://oneuptime.test")
    .with_signing_key(SECRET);

    let record = |id: Uuid, title: &str, description: &str, number: &str, told: [Value; 2]| {
        let [plain, prefixed] = told;
        json!({
            "id": id,
            "title": title,
            "description": description,
            number: plain,
            format!("{number}WithPrefix"): prefixed,
        })
    };
    let with_level = |mut record: Value, severity: &str, state: &str| {
        record["severity"] = json!(severity);
        record["state"] = json!(state);
        record
    };
    for (event_type, column, about, event, key, expected) in [
        (
            "Incident Created",
            "triggeredByIncidentId",
            incident,
            "on-call.incident.created",
            "incident",
            with_level(
                record(
                    incident,
                    "Checkout is down",
                    "No answer for 5 minutes",
                    "incidentNumber",
                    [json!(42), json!("INC-42")],
                ),
                "Sev 1",
                "Created",
            ),
        ),
        (
            "Alert Created",
            "triggeredByAlertId",
            alert,
            "on-call.alert.created",
            "alert",
            with_level(
                record(
                    alert,
                    "CPU above 90%",
                    "Host web-1",
                    "alertNumber",
                    [json!(7), json!("ALT-7")],
                ),
                "Crit",
                "Triggered",
            ),
        ),
        (
            "Incident Episode Created",
            "triggeredByIncidentEpisodeId",
            incident_episode,
            "on-call.incidentEpisode.created",
            "incidentEpisode",
            with_level(
                record(
                    incident_episode,
                    "Payments fail",
                    "",
                    "episodeNumber",
                    [json!(2), Value::Null],
                ),
                "Sev 1",
                "Created",
            ),
        ),
        (
            "Alert Episode Created",
            "triggeredByAlertEpisodeId",
            alert_episode,
            "on-call.alertEpisode.created",
            "alertEpisode",
            with_level(
                record(
                    alert_episode,
                    "Slow queries",
                    "",
                    "episodeNumber",
                    [json!(3), json!("AE-3")],
                ),
                "Crit",
                "Triggered",
            ),
        ),
        // A test page names the severity its rules are tried for.
        (
            "Test Page",
            "testPageSeverityId",
            alert_severity,
            "test",
            "testPage",
            json!({ "recordKind": "Alert", "severity": "Crit" }),
        ),
    ] {
        let is_test = event == "test";
        let (run, rule) = (Uuid::new_v4(), seed.esc_rule_id);
        // A record is named by the run and by the person's log, a test page by the run alone.
        let (run_columns, run_values) = if is_test {
            (
                format!(r#", "{column}", "testPageRecordKind""#),
                format!(", '{about}', 'Alert'"),
            )
        } else {
            (format!(r#", "{column}""#), format!(", '{about}'"))
        };
        let (log_column, log_value) = if is_test {
            (String::new(), String::new())
        } else {
            (run_columns.clone(), run_values.clone())
        };
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", version, "projectId", "onCallDutyPolicyId", status, "statusMessage", "userNotificationEventType", "onCallPolicyExecutionRepeatCount"{run_columns})
               VALUES ('{run}', 1, '{project}', '{policy}', 'Executing', 'Paging', '{event_type}', 1{run_values});
               INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyEscalationRuleId", "userNotificationEventType", status, "statusMessage", "alertSentToUserId")
               VALUES ('{run}', 1, '{project}', '{policy}', '{run}', '{rule}', '{event_type}', 'Executing', 'Sending', '{person}');
               INSERT INTO "UserOnCallLog" ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "onCallDutyPolicyEscalationRuleId", "userId", "userNotificationEventType", status, "statusMessage"{log_column})
               VALUES ('{run}', 1, '{project}', '{policy}', '{run}', '{run}', '{rule}', '{person}', '{event_type}', 'Scheduled', 'Queued'{log_value});"#
        )))
        .execute(&pool)
        .await?;
        let sent = dispatcher
            .dispatch_page(
                &project.to_string(),
                &run.to_string(),
                &person.to_string(),
                "Paging",
            )
            .await?;
        assert!(sent, "{event_type}");
        on_their_way::finish().await;

        let received = std::mem::take(&mut *posts.lock());
        let [(header, body)] = received.as_slice() else {
            return Err(format!("{event_type}: {received:?}").into());
        };
        assert_eq!(header, event);
        assert_eq!(body["eventType"], event);
        let sent_at: chrono::DateTime<Utc> =
            body["timestamp"].as_str().ok_or("no time")?.parse()?;
        assert!((Utc::now() - sent_at).num_minutes() < 1);
        for (field, id) in [
            ("projectId", project),
            ("userId", person),
            ("onCallPolicyId", policy),
            ("onCallPolicyEscalationRuleId", rule),
        ] {
            assert_eq!(body[field], json!(id), "{event_type}: {field}");
        }
        let mut told = body[key].clone();
        if is_test {
            assert_eq!(body["isTestPage"], true);
            let fields = told.as_object_mut().ok_or("no test page")?;
            assert_eq!(fields.remove("executionLogId"), Some(json!(run)));
            let acknowledge = fields.remove("acknowledgeUrl");
            assert!(acknowledge.is_some_and(|link| link
                .as_str()
                .is_some_and(|link| link.starts_with("https://oneuptime.test/"))));
        }
        assert_eq!(told, expected, "{event_type}");
    }
    Ok(())
}

// ============================================================================
// 3. hooks/oncall/methods_and_runs.rs
// ============================================================================

#[tokio::test]
async fn oncall_hooks_notification_methods_runs_and_pages_pg() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seed = seed_base_project(&pool, "hooks").await?;
    let maya_in_slack = WorkspaceAccount {
        id: "U_SLACK_PROV".to_string(),
        name: Some("maya.sre".to_string()),
        connected_as: None,
    };
    let channels = RecordedChannels::connected_to(
        vec![WorkspaceType::Slack],
        vec![(
            seed.user_id.to_string(),
            WorkspaceType::Slack,
            maya_in_slack,
        )],
    );
    let service = build_hooked_service_with(&pool, Arc::new(channels))?;
    let root = InteractionProps::root();
    sqlx::query(
        r#"UPDATE "Project" SET "enableSmsNotifications" = TRUE, "enableCallNotifications" = TRUE,
               "enableWhatsAppNotifications" = TRUE, "enableTelegramNotifications" = TRUE"#,
    )
    .execute(&pool)
    .await?;

    // 1. Verifiable channels (Email, SMS, Call, WhatsApp, Telegram) — unverified create stamps code + expiry + dispatches, delete cascades to UserNotificationRule!
    let email_tbl = find_table("UserEmail").ok_or("UserEmail")?;
    let mut email_row = PgRow::new();
    email_row.insert("projectId".to_string(), json!(seed.project_id.to_string()));
    email_row.insert("userId".to_string(), json!(seed.user_id.to_string()));
    email_row.insert("email".to_string(), json!("verify@oneuptime.test"));
    email_row.insert("isAddedByAdmin".to_string(), json!(false));
    let created_email = service
        .create(email_tbl, email_row, &root, Vec::new())
        .await?
        .record;
    // Nobody is answered a code, nor the digest of it that the row keeps.
    assert_eq!(created_email.get("verificationCode"), None);
    assert!(created_email.get("verificationCodeExpiresAt").is_some());
    let created_email_id = created_email
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("email id")?
        .to_string();
    let digest: String =
        sqlx::query_scalar(r#"SELECT "verificationCode" FROM "UserEmail" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&created_email_id)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(digest.len(), 64);

    // Root pre-verified SMS, Call, WhatsApp: no code is sent, so no account is needed.
    for (tbl_name, dest_col, dest_val) in [
        ("UserSMS", "phone", "+15552223333"),
        ("UserCall", "phone", "+15552224444"),
        ("UserWhatsApp", "phone", "+15552225555"),
    ] {
        let tbl = find_table(tbl_name).ok_or(tbl_name)?;
        let mut r = PgRow::new();
        r.insert("projectId".to_string(), json!(seed.project_id.to_string()));
        r.insert("userId".to_string(), json!(seed.user_id.to_string()));
        r.insert(dest_col.to_string(), json!(dest_val));
        r.insert("isVerified".to_string(), json!(true));
        r.insert("isAddedByAdmin".to_string(), json!(false));
        let created = service.create(tbl, r, &root, Vec::new()).await?.record;
        assert_eq!(created.get("isVerified"), Some(&json!(true)));
    }
    let tg_tbl = find_table("UserTelegram").ok_or("UserTelegram")?;
    let mut tg_row = PgRow::new();
    tg_row.insert("projectId".to_string(), json!(seed.project_id.to_string()));
    tg_row.insert("userId".to_string(), json!(seed.user_id.to_string()));
    let created_tg = service
        .create(tg_tbl, tg_row, &root, Vec::new())
        .await?
        .record;
    let tg_id = Uuid::parse_str(
        created_tg
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("tg id")?,
    )?;
    let tg_code: String =
        sqlx::query_scalar(r#"SELECT "verificationCode" FROM "UserTelegram" WHERE "_id" = $1"#)
            .bind(tg_id)
            .fetch_one(&pool)
            .await?;
    assert!(tg_code.contains('_'), "tg_code={tg_code}");

    // Cascade delete of UserNotificationRule when UserEmail is deleted
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule"
           ("_id", version, "projectId", "userId", "ruleType", "userEmailId", "notifyAfterMinutes", "repeatEveryMinutes", "pushNotificationLevel")
           VALUES ($1, 1, $2, $3, 'When incident on-call policy is executed', $4, 0, 0, 'Critical')"#,
    )
    .bind(rule_id)
    .bind(seed.project_id)
    .bind(seed.user_id)
    .bind(Uuid::parse_str(&created_email_id)?)
    .execute(&pool)
    .await?;
    let mut del_q = Map::new();
    del_q.insert("_id".to_string(), json!(created_email_id));
    service
        .delete_by(email_tbl, DeleteBy::new(del_q, root.clone()))
        .await?;
    let rule_row: Option<Option<chrono::DateTime<Utc>>> =
        sqlx::query_scalar(r#"SELECT "deletedAt" FROM "UserNotificationRule" WHERE "_id" = $1"#)
            .bind(rule_id)
            .fetch_optional(&pool)
            .await?;
    assert!(
        rule_row.is_none() || rule_row.flatten().is_some(),
        "deleting UserEmail must cascade delete or soft-delete UserNotificationRule"
    );

    // 2. UserWebhook URL validation on create & update
    let wh_tbl = find_table("UserWebhook").ok_or("UserWebhook")?;
    for bad_url in ["", "not-a-url", "ftp://example.com/hook"] {
        let mut r = PgRow::new();
        r.insert("projectId".to_string(), json!(seed.project_id.to_string()));
        r.insert("userId".to_string(), json!(seed.user_id.to_string()));
        r.insert("name".to_string(), json!("Bad"));
        r.insert("webhookUrl".to_string(), json!(bad_url));
        assert!(matches!(
            service.create(wh_tbl, r, &root, Vec::new()).await,
            Err(DbError::BadData(_))
        ));
    }
    let mut good_wh = PgRow::new();
    good_wh.insert("projectId".to_string(), json!(seed.project_id.to_string()));
    good_wh.insert("userId".to_string(), json!(seed.user_id.to_string()));
    good_wh.insert("name".to_string(), json!("Good"));
    good_wh.insert("webhookUrl".to_string(), json!("https://93.184.216.34/ok"));
    let created_wh = service
        .create(wh_tbl, good_wh, &root, Vec::new())
        .await?
        .record;
    let wh_uuid = Uuid::parse_str(
        created_wh
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("wh id")?,
    )?;
    let mut bad_upd = PgRow::new();
    bad_upd.insert("webhookUrl".to_string(), json!("javascript:alert(1)"));
    assert!(matches!(
        service
            .update_by(wh_tbl, UpdateBy::by_id(wh_uuid, bad_upd, root.clone()))
            .await,
        Err(DbError::BadData(_))
    ));
    let mut ok_upd = PgRow::new();
    ok_upd.insert("webhookUrl".to_string(), json!("https://93.184.216.34/v2"));
    service
        .update_by(wh_tbl, UpdateBy::by_id(wh_uuid, ok_upd, root.clone()))
        .await?;

    // 3. UserSlack provisioning from WorkspaceUserAuthToken + duplicate refusal
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           (version, "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData")
           VALUES (1, $1, 'Slack', 'T1', 'xoxb-1', '{}'::jsonb)"#,
    )
    .bind(seed.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken"
           ("_id", version, "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData")
           VALUES ($1, 1, $2, $3, 'Slack', 'U_SLACK_PROV', 'tok', '{"userId":"U_SLACK_PROV"}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seed.project_id)
    .bind(seed.user_id)
    .execute(&pool)
    .await?;
    let slk_tbl = find_table("UserSlack").ok_or("UserSlack")?;
    let mut slk_row = PgRow::new();
    slk_row.insert("projectId".to_string(), json!(seed.project_id.to_string()));
    slk_row.insert("userId".to_string(), json!(seed.user_id.to_string()));
    let created_slk = service
        .create(slk_tbl, slk_row.clone(), &root, Vec::new())
        .await?
        .record;
    assert_eq!(
        created_slk.get("slackUserId").and_then(Value::as_str),
        Some("U_SLACK_PROV")
    );
    assert_eq!(
        created_slk.get("slackUserName").and_then(Value::as_str),
        Some("maya.sre")
    );
    assert_eq!(
        created_slk.get("isVerified").and_then(Value::as_bool),
        Some(true)
    );
    // Duplicate refused
    assert!(matches!(
        service.create(slk_tbl, slk_row, &root, Vec::new()).await,
        Err(DbError::BadData(_))
    ));

    // 4. RunHooks: non-root missing policyId, non-root Test Page, Waiting (within 7d / same year / next year), past pagingStartsAt, archived policy, update feed news vs refresh
    let run_tbl = find_table("OnCallDutyPolicyExecutionLog").ok_or("Run table")?;
    let mut non_root =
        InteractionProps::for_user(seed.user_id.to_string(), Some(seed.project_id.to_string()));
    non_root.is_master_admin = true; // bypasses RBAC so RunHooks::on_before_create runs directly!
    let mut no_pol = PgRow::new();
    no_pol.insert("projectId".to_string(), json!(seed.project_id.to_string()));
    no_pol.insert(
        "userNotificationEventType".to_string(),
        json!("Incident Created"),
    );
    assert!(matches!(
        service.create(run_tbl, no_pol, &non_root, Vec::new()).await,
        Err(DbError::BadData(m)) if m == ON_CALL_POLICY_REQUIRED_MESSAGE
    ));
    let mut test_run = PgRow::new();
    test_run.insert("projectId".to_string(), json!(seed.project_id.to_string()));
    test_run.insert(
        "onCallDutyPolicyId".to_string(),
        json!(seed.policy_id.to_string()),
    );
    test_run.insert("userNotificationEventType".to_string(), json!("Test Page"));
    assert!(matches!(
        service.create(run_tbl, test_run, &non_root, Vec::new()).await,
        Err(DbError::BadData(m)) if m == ON_CALL_TEST_PAGE_STARTED_ELSEWHERE_MESSAGE
    ));

    // Waiting run across future windows (2h ahead, 30d ahead, 400d ahead) + past pagingStartsAt
    for delta_days in [0_i64, 30, 400] {
        let starts = Utc::now() + ChronoDuration::days(delta_days) + ChronoDuration::hours(2);
        let mut r = PgRow::new();
        r.insert("projectId".to_string(), json!(seed.project_id.to_string()));
        r.insert(
            "onCallDutyPolicyId".to_string(),
            json!(seed.policy_id.to_string()),
        );
        r.insert(
            "userNotificationEventType".to_string(),
            json!("Incident Created"),
        );
        r.insert("pagingStartsAt".to_string(), json!(starts.to_rfc3339()));
        let created = service.create(run_tbl, r, &root, Vec::new()).await?.record;
        assert_eq!(
            created.get("status").and_then(Value::as_str),
            Some("Waiting")
        );
        assert!(created
            .get("statusMessage")
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with("Waiting. Paging starts")));
    }

    // Past pagingStartsAt flips Waiting -> Scheduled
    let mut past_r = PgRow::new();
    past_r.insert("projectId".to_string(), json!(seed.project_id.to_string()));
    past_r.insert(
        "onCallDutyPolicyId".to_string(),
        json!(seed.policy_id.to_string()),
    );
    past_r.insert(
        "userNotificationEventType".to_string(),
        json!("Incident Created"),
    );
    past_r.insert("status".to_string(), json!("Waiting"));
    past_r.insert(
        "pagingStartsAt".to_string(),
        json!((Utc::now() - ChronoDuration::hours(1)).to_rfc3339()),
    );
    let created_past = service
        .create(run_tbl, past_r, &root, Vec::new())
        .await?
        .record;
    assert_eq!(
        created_past.get("status").and_then(Value::as_str),
        Some("Scheduled")
    );
    let run_uuid = Uuid::parse_str(
        created_past
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("run id")?,
    )?;
    // Update run with non-news status + news status
    let mut u1 = PgRow::new();
    u1.insert("status".to_string(), json!("Executing"));
    service
        .update_by(run_tbl, UpdateBy::by_id(run_uuid, u1, root.clone()))
        .await?;
    let mut u2 = PgRow::new();
    u2.insert("status".to_string(), json!("Execution Completed"));
    service
        .update_by(run_tbl, UpdateBy::by_id(run_uuid, u2, root.clone()))
        .await?;

    // Archived policy -> Error with ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE
    let arch_pol = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", version, "projectId", name, slug, "isArchived")
           VALUES ($1, 1, $2, 'Archived Pol', $3, TRUE)"#,
    )
    .bind(arch_pol)
    .bind(seed.project_id)
    .bind(format!("arch-{}", arch_pol.simple()))
    .execute(&pool)
    .await?;
    let mut arch_run = PgRow::new();
    arch_run.insert("projectId".to_string(), json!(seed.project_id.to_string()));
    arch_run.insert(
        "onCallDutyPolicyId".to_string(),
        json!(arch_pol.to_string()),
    );
    arch_run.insert(
        "userNotificationEventType".to_string(),
        json!("Incident Created"),
    );
    let created_arch = service
        .create(run_tbl, arch_run, &root, Vec::new())
        .await?
        .record;
    assert_eq!(
        created_arch.get("status").and_then(Value::as_str),
        Some("Error")
    );
    assert_eq!(
        created_arch.get("statusMessage").and_then(Value::as_str),
        Some(ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE)
    );

    // 5. PageHooks (`UserOnCallLog`): create forces Scheduled, update propagates statuses to ExecutionLogTimeline, rejects invalid status!
    let exec_tl = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
           ("_id", version, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyEscalationRuleId", "userNotificationEventType", status, "statusMessage", "isAcknowledged", "isNextInRotation", "alertSentToUserId")
           VALUES ($1, 1, $2, $3, $4, $5, 'Incident Created', 'Started', 'Started', FALSE, FALSE, $6)"#,
    )
    .bind(exec_tl)
    .bind(seed.project_id)
    .bind(seed.policy_id)
    .bind(run_uuid)
    .bind(seed.esc_rule_id)
    .bind(seed.user_id)
    .execute(&pool)
    .await?;
    let page_tbl = find_table("UserOnCallLog").ok_or("UserOnCallLog")?;
    let mut p_row = PgRow::new();
    p_row.insert("projectId".to_string(), json!(seed.project_id.to_string()));
    p_row.insert(
        "onCallDutyPolicyId".to_string(),
        json!(seed.policy_id.to_string()),
    );
    p_row.insert(
        "onCallDutyPolicyExecutionLogId".to_string(),
        json!(run_uuid.to_string()),
    );
    p_row.insert(
        "onCallDutyPolicyExecutionLogTimelineId".to_string(),
        json!(exec_tl.to_string()),
    );
    p_row.insert("userId".to_string(), json!(seed.user_id.to_string()));
    p_row.insert(
        "userNotificationEventType".to_string(),
        json!("Incident Created"),
    );
    p_row.insert("status".to_string(), json!("Executing"));
    p_row.insert("statusMessage".to_string(), json!("Queued"));
    let created_page = service
        .create(page_tbl, p_row, &root, Vec::new())
        .await?
        .record;
    assert_eq!(
        created_page.get("status").and_then(Value::as_str),
        Some("Scheduled")
    );
    let page_uuid = Uuid::parse_str(
        created_page
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("page id")?,
    )?;

    for (page_st, expect_tl_st) in [
        ("Executing", "Executing"),
        ("Completed", "Notification Sent"),
        ("Error", "Error"),
        ("Started", "Started"),
        ("Already Paged", "Already Paged"),
        ("Passed On", "Passed On"),
    ] {
        let mut up = PgRow::new();
        up.insert("status".to_string(), json!(page_st));
        up.insert("statusMessage".to_string(), json!(format!("msg-{page_st}")));
        service
            .update_by(page_tbl, UpdateBy::by_id(page_uuid, up, root.clone()))
            .await?;
        let tl_st: String = sqlx::query_scalar(
            r#"SELECT status FROM "OnCallDutyPolicyExecutionLogTimeline" WHERE "_id" = $1"#,
        )
        .bind(exec_tl)
        .fetch_one(&pool)
        .await?;
        assert_eq!(tl_st, expect_tl_st);
    }
    // Once timeline is Passed On, a subsequent Completed update preserves Passed On!
    let mut comp_after_pass = PgRow::new();
    comp_after_pass.insert("status".to_string(), json!("Completed"));
    service
        .update_by(
            page_tbl,
            UpdateBy::by_id(page_uuid, comp_after_pass, root.clone()),
        )
        .await?;
    let still_passed: String = sqlx::query_scalar(
        r#"SELECT status FROM "OnCallDutyPolicyExecutionLogTimeline" WHERE "_id" = $1"#,
    )
    .bind(exec_tl)
    .fetch_one(&pool)
    .await?;
    assert_eq!(still_passed, "Passed On");

    // Invalid status rejected
    let mut inv_st = PgRow::new();
    inv_st.insert("status".to_string(), json!("BogusStatus"));
    assert!(matches!(
        service.update_by(page_tbl, UpdateBy::by_id(page_uuid, inv_st, root.clone())).await,
        Err(DbError::BadData(m)) if m == "Invalid status"
    ));

    Ok(())
}

// ============================================================================
// 4. policy_runs/execute_pending.rs
// ============================================================================

#[tokio::test]
async fn execute_pending_runs_all_lifecycle_waiting_archived_test_and_direct_paths_pg() -> TestResult
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seed = seed_base_project(&pool, "execp").await?;
    let cache = Arc::new(LocalCacheBackend::new(256));
    let oncall_store = Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let dispatcher = Arc::new(LiveNotificationDispatcher::new(
        pool.clone(),
        None,
        Arc::new(InMemoryTwilioAccounts::new()),
        SECRET,
        None,
    ));
    let now = Utc::now();

    // Archived policy
    let arch_pol = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", version, "projectId", name, slug, "isArchived")
           VALUES ($1, 1, $2, 'Old Pol', $3, TRUE)"#,
    )
    .bind(arch_pol)
    .bind(seed.project_id)
    .bind(format!("arch-{}", arch_pol.simple()))
    .execute(&pool)
    .await?;

    // Open, acked, resolved incidents
    let inc_open = Uuid::new_v4();
    let inc_acked = Uuid::new_v4();
    let inc_res = Uuid::new_v4();
    for (id, slug, st) in [
        (inc_open, "ep-open", seed.inc_created),
        (inc_acked, "ep-acked", seed.inc_acked),
        (inc_res, "ep-res", seed.inc_resolved),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix")
               VALUES ($1, 1, $2, 'Inc', $3, $4, $5, 1, '#1')"#,
        )
        .bind(id).bind(seed.project_id).bind(slug).bind(st).bind(seed.inc_sev_id).execute(&pool).await?;
    }

    let insert_run = |pool: PgPool,
                      pol: Option<Uuid>,
                      status: &'static str,
                      ev_type: &'static str,
                      inc: Option<Uuid>,
                      paging_starts: Option<chrono::DateTime<Utc>>,
                      created_at: chrono::DateTime<Utc>| async move {
        let rid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
               ("_id", version, "projectId", "onCallDutyPolicyId", status, "statusMessage", "userNotificationEventType",
                "triggeredByIncidentId", "pagingStartsAt", "createdAt", "lastEscalationRuleExecutedAt",
                "executeNextEscalationRuleInMinutes", "onCallPolicyExecutionRepeatCount", "isObserverPage", "scheduleGapRetryCount", "testPageWalksEscalation")
               VALUES ($1, 1, $2, $3, $4, 'msg', $5, $6, $7, $8, $8, 1, 1, FALSE, 0, FALSE)"#,
        )
        .bind(rid)
        .bind(seed.project_id)
        .bind(pol)
        .bind(status)
        .bind(ev_type)
        .bind(inc)
        .bind(paging_starts)
        .bind(created_at)
        .execute(&pool)
        .await?;
        Ok::<Uuid, sqlx::Error>(rid)
    };

    // 1. Archived policy Waiting & Executing
    let run_arch_wait = insert_run(
        pool.clone(),
        Some(arch_pol),
        "Waiting",
        "Incident Created",
        Some(inc_open),
        Some(now - ChronoDuration::minutes(5)),
        now - ChronoDuration::minutes(10),
    )
    .await?;
    let run_arch_exec = insert_run(
        pool.clone(),
        Some(arch_pol),
        "Executing",
        "Incident Created",
        Some(inc_open),
        None,
        now - ChronoDuration::minutes(10),
    )
    .await?;
    // 2. Resolved & Acknowledged incident runs -> ended cleanly
    let run_res = insert_run(
        pool.clone(),
        Some(seed.policy_id),
        "Executing",
        "Incident Created",
        Some(inc_res),
        None,
        now - ChronoDuration::minutes(10),
    )
    .await?;
    let run_ack = insert_run(
        pool.clone(),
        Some(seed.policy_id),
        "Executing",
        "Incident Created",
        Some(inc_acked),
        None,
        now - ChronoDuration::minutes(10),
    )
    .await?;
    // 3. Future Waiting run -> skipped
    let run_future_wait = insert_run(
        pool.clone(),
        Some(seed.policy_id),
        "Waiting",
        "Incident Created",
        Some(inc_open),
        Some(now + ChronoDuration::hours(2)),
        now - ChronoDuration::minutes(1),
    )
    .await?;
    // 4. Test page timed out (>15 min) -> ended
    let run_test_timeout = insert_run(
        pool.clone(),
        Some(seed.policy_id),
        "Executing",
        "Test Page",
        None,
        None,
        now - ChronoDuration::minutes(20),
    )
    .await?;
    // 5. Direct page (policyId IS NULL) whose pages are already over -> ended
    let run_direct_done = insert_run(
        pool.clone(),
        None,
        "Executing",
        "Incident Created",
        Some(inc_open),
        None,
        now - ChronoDuration::minutes(40),
    )
    .await?;

    let cfg = RunMessageConfig::default();
    let deps = ExecutePendingDeps {
        pool: &pool,
        cache: cache.as_ref(),
        oncall_store,
        dispatcher,
        run_message_config: &cfg,
    };
    assert!(format!("{deps:?}").contains("ExecutePendingDeps"));
    let summary = execute_pending_runs(deps, now, &|| false).await?;
    on_their_way::finish().await;
    assert!(summary.ended >= 5, "summary={summary:?}");
    assert!(summary.processed() >= 5);

    let (st_aw, msg_aw): (String, String) = sqlx::query_as(
        r#"SELECT status, "statusMessage" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(run_arch_wait)
    .fetch_one(&pool)
    .await?;
    assert_eq!(st_aw, "Error");
    assert_eq!(msg_aw, "Not executed: this on-call policy is archived, so it paged no one. Unarchive it to use it again.");

    let (st_ae, msg_ae): (String, String) = sqlx::query_as(
        r#"SELECT status, "statusMessage" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(run_arch_exec)
    .fetch_one(&pool)
    .await?;
    assert_eq!(st_ae, "Execution Completed");
    assert_eq!(msg_ae, POLICY_ARCHIVED_STOPPED_MESSAGE);

    for rid in [run_res, run_ack, run_test_timeout, run_direct_done] {
        let st: String = sqlx::query_scalar(
            r#"SELECT status FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
        )
        .bind(rid)
        .fetch_one(&pool)
        .await?;
        assert!(st.starts_with("Execution Completed"), "rid={rid} st={st}");
    }
    let st_fw: String =
        sqlx::query_scalar(r#"SELECT status FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#)
            .bind(run_future_wait)
            .fetch_one(&pool)
            .await?;
    assert_eq!(st_fw, "Waiting");

    Ok(())
}
