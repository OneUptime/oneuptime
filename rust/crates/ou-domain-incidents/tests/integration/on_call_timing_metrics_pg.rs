//! Live PostgreSQL + Valkey + mock-provider integration tests for on-call timing metrics
//! (`notification.time_to_send` and `notification.send.lag`) and custom channel labels
//! (`notification.custom_channel.id` / `notification.custom_channel.name`).
//!
//! Covers every path in Node's `OnCallPageTiming.ts`, `OnCallSendLag.ts`, and
//! `UserOnCallLogTimelineService.ts`:
//! - Record creation -> `record_created` and monitor-triggered -> `monitor_data_received`
//! - Failed send records nothing and cleans up Valkey timing keys
//! - Held `Waiting` run waking up -> `page_started` timed from `pagingStartsAt`
//! - Page again after ack timeout -> `page_started` timed from `max(clock + timeout, policy.updatedAt)`
//! - Direct page -> `page_started`
//! - Custom notification channel on-call page -> `notification.custom_channel.id` & `.name`
//!   across `SEND_COUNT`, `SEND_DURATION`, and `TIME_TO_SEND`
//! - Later escalation level -> `send.lag` (`escalation`)
//! - Policy repeat wrap-around -> `send.lag` (`policy_repeat`)
//! - Delayed user notification rule -> `send.lag` (`rule_wait`), including `rules_checked_at` clamp
//! - Repeating push rule -> `send.lag` (`repeat`)
//! - CRUD `UserOnCallLogTimeline` update to `"Sent"` -> atomic Valkey take, recorded at most once

use std::sync::Arc;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::IntoResponse;
use axum::{Json, Router};
use chrono::{Duration, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UpdateBy,
};
use ou_delivery_ledger::timing::{
    self, PageStartMoment, PAGE_START_CACHE_NAMESPACE, RUN_PAGE_START_CACHE_NAMESPACE,
};
use ou_domain_incidents::escalation::{
    DirectPageAbout, DirectPageAsk, DirectPageRequest, DirectPageTargets, EscalationEngine, StartExecutionRequest,
    TriggeredRecordKind,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::paging_feed::PagingFeed;
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::policy_runs::execute_pending::{execute_pending_runs, ExecutePendingDeps};
use ou_domain_incidents::policy_runs::page_again::{page_again_after_ack_timeout, PageAgainDeps};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::policy_runs::user_on_call_pending::{
    execute_pending_user_on_call_logs, UserOnCallPendingDeps,
};
use ou_domain_incidents::state::{
    EscalationRuleRecord, ManualClock, NotificationDispatcher, OnCallPolicyRecord, OnCallStore,
};
use ou_domain_incidents::twilio::InMemoryTwilioAccounts;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::DashboardUrl;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::messaging_push::ExpoPushClient;
use ou_runtime::app_metrics::notification::{
    PageStartKind, CHANNEL, CUSTOM_CHANNEL_ID, CUSTOM_CHANNEL_NAME, ON_CALL_PAGE, OUTCOME,
    PAGE_START, PROVIDER, PROVIDER_CONFIG, SCHEDULE, SEND_COUNT, SEND_DURATION, SEND_LAG,
    TIME_TO_SEND, TRIGGER_TYPE,
};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const PROJ: &str = "11111111-1111-4111-8111-111111111121";
const ADA: &str = "22222222-2222-4222-8222-222222222221";
const GRACE: &str = "33333333-3333-4333-8333-333333333321";
const INC_1: &str = "55555555-5555-4555-8555-555555555521";
const INC_STATE: &str = "77777777-7777-4777-8777-777777777721";
const INC_SEV: &str = "88888888-8888-4888-8888-888888888821";
const TEAM: &str = "99999999-9999-4999-8999-999999999921";
const POLICY: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaa21";
const RULE_1: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbb21";
const RULE_2: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbb22";
const HOST: &str = "oneuptime.example.com";
const SECRET: &str = "timing-metrics-test-secret";

/// Serializes histogram assertions when `cargo test` runs tests in one process.
static METRICS_GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug)]
struct EveryFeature;

impl EnterpriseFeatures for EveryFeature {
    fn is_feature_active(&self, _feature: &str) -> bool {
        true
    }
}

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
        Ok(Some("mock-msg-id".to_string()))
    }
}

#[derive(Debug, Clone, Default)]
struct MockMailTransports {
    sent: Arc<Mutex<Vec<EmailMessage>>>,
    fail_with: Arc<Mutex<Option<String>>>,
}

impl MockMailTransports {
    fn transport(&self) -> RecordingMailTransport {
        RecordingMailTransport {
            sent: Arc::clone(&self.sent),
            fail_with: Arc::clone(&self.fail_with),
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
        Ok(Box::new(MockMailTransports::transport(self)))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(MockMailTransports::transport(self))
    }
}

struct World {
    pool: PgPool,
    service: Arc<PgService>,
    cache: Arc<dyn CacheBackend>,
    transports: MockMailTransports,
    engine: EscalationEngine,
    store: Arc<dyn OnCallStore>,
    live: Arc<LiveNotificationDispatcher>,
    dispatcher: Arc<dyn NotificationDispatcher>,
    webhook_base: String,
    webhook_hits: Arc<Mutex<Vec<String>>>,
    expo_hits: Arc<Mutex<usize>>,
    _db: TestPgDatabase,
}

async fn start_mock_http() -> TestResult<(String, Arc<Mutex<Vec<String>>>, Arc<Mutex<usize>>)> {
    let webhook_hits: Arc<Mutex<Vec<String>>> = Arc::default();
    let expo_hits: Arc<Mutex<usize>> = Arc::default();
    let wh = Arc::clone(&webhook_hits);
    let ex = Arc::clone(&expo_hits);
    let app = Router::new().fallback(move |req: Request<Body>| {
        let wh = Arc::clone(&wh);
        let ex = Arc::clone(&ex);
        async move {
            let path = req.uri().path().to_string();
            if path.starts_with("/expo/send") {
                *ex.lock() += 1;
                return (
                    StatusCode::OK,
                    Json(json!({ "data": [{ "status": "ok", "id": "expo-ticket-1" }] })),
                )
                    .into_response();
            }
            wh.lock().push(path);
            StatusCode::OK.into_response()
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((base, webhook_hits, expo_hits))
}

async fn seed_base(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{ADA}', 'Ada Lovelace', 'ada@example.com', 'ada-t1', 1, 'System', now(), now()),
                  ('{GRACE}', 'Grace Hopper', 'grace@example.com', 'grace-t2', 1, 'System', now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{PROJ}', 'Acme Corp', 'acme-timing-1', 1, 'System', now(), now());
           INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{INC_STATE}', '{PROJ}', 'Investigating', 'investigating-t1', '#dc2626', 1, true, false, false, 1, 'System', now(), now());
           INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{INC_SEV}', '{PROJ}', 'Critical', 'critical-t1', '#dc2626', 1, 1, 'System', now(), now());
           INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{TEAM}', '{PROJ}', 'SRE', 'sre-t1', 1, 'System', now(), now());
           INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId", "hasAcceptedInvitation", "invitationAcceptedAt", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{TEAM}', '{PROJ}', '{ADA}', true, now(), 1, 'System', now(), now()),
                  (gen_random_uuid(), '{TEAM}', '{PROJ}', '{GRACE}', true, now(), 1, 'System', now(), now());
           INSERT INTO "Incident" ("_id", "projectId", "title", "description", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{INC_1}', '{PROJ}', 'API Outage', 'Elevated 500s', 'api-outage-t1', '{INC_STATE}', '{INC_SEV}', 1, 'INC-1', 1, 'System', now(), now());"#
    )))
    .execute(pool)
    .await?;

    for user in [ADA, GRACE] {
        let email_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "verificationCode",
                   "isVerified", "version", "createdAt", "updatedAt")
               VALUES ($1, $2::uuid, $3::uuid, $4, '123456', true, 1, now(), now())"#,
        )
        .bind(email_id)
        .bind(PROJ)
        .bind(user)
        .bind(format!("{user}@oncall.example.com"))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType",
                   "incidentSeverityId", "userEmailId", "notifyAfterMinutes", "isOptOut", "version",
                   "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), $1::uuid, $2::uuid,
                   'When incident on-call policy is executed', $3::uuid, $4, 0, false, 1, now(), now())"#,
        )
        .bind(PROJ)
        .bind(user)
        .bind(INC_SEV)
        .bind(email_id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn new_world(use_valkey: bool) -> TestResult<Option<World>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let cache: Arc<dyn CacheBackend> = if use_valkey {
        let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
            return Ok(None);
        };
        Arc::new(ValkeyCacheBackend::connect(&url).await?)
    } else {
        Arc::new(LocalCacheBackend::new(500))
    };
    seed_base(&pool).await?;
    let (webhook_base, webhook_hits, expo_hits) = start_mock_http().await?;
    let dashboard = DashboardUrl::new(true, HOST);
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_dashboard_url(dashboard.clone())
            .with_encryption_secret(SECRET)
            .with_cache(Arc::clone(&cache)),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let feed = PagingFeed::new(pool.clone(), Arc::clone(&service), dashboard)
        .with_cache(Arc::clone(&cache));
    let transports = MockMailTransports::default();
    let mail_env = ServerEmailEnvironmentReading {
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
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(transports.clone()),
        mail_env,
        EmailRenderSettings::default(),
        "https://admin.oneuptime.test".to_string(),
    ));
    let live = Arc::new(
        LiveNotificationDispatcher::new(
            pool.clone(),
            Some(mail),
            Arc::new(InMemoryTwilioAccounts::new()),
            SECRET,
            None,
        )
        .with_cache(Arc::clone(&cache))
        .with_paging_feed(feed.clone())
        .with_enterprise_features(Arc::new(EveryFeature))
        .with_webhook_ssrf_policy(SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        })
        .with_expo_push_client(ExpoPushClient::new(
            format!("{webhook_base}/expo/send"),
            format!("{webhook_base}/expo/receipts"),
            Some("expo-test-token".to_string()),
        )),
    );
    let dispatcher: Arc<dyn NotificationDispatcher> = live.clone();
    let store: Arc<dyn OnCallStore> = Arc::new(
        PgOnCallStore::new(pool.clone(), SECRET, None)
            .with_paging_feed(feed)
            .with_enterprise_features(Arc::new(EveryFeature)),
    );
    store
        .upsert_policy(OnCallPolicyRecord {
            id: POLICY.to_string(),
            project_id: PROJ.to_string(),
            name: "Payments".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    for (id, order, name, user) in [(RULE_1, 1, "Level 1", ADA), (RULE_2, 2, "Level 2", GRACE)] {
        store
            .upsert_escalation_rule(EscalationRuleRecord {
                id: id.to_string(),
                project_id: PROJ.to_string(),
                on_call_duty_policy_id: POLICY.to_string(),
                name: name.to_string(),
                order,
                escalate_after_in_minutes: 10,
                user_ids: vec![user.to_string()],
                team_ids: Vec::new(),
                schedule_ids: Vec::new(),
                next_in_rotation_schedule_ids: Vec::new(),
            })
            .await?;
    }
    let clock = Arc::new(ManualClock::new(Utc::now()));
    let engine = EscalationEngine::new(Arc::clone(&store), Arc::clone(&dispatcher), clock);
    Ok(Some(World {
        pool,
        service,
        cache,
        transports,
        engine,
        store,
        live,
        dispatcher,
        webhook_base,
        webhook_hits,
        expo_hits,
        _db: db,
    }))
}

fn tts_snapshot(channel: &str, start: &str, trigger: &str) -> (u64, f64) {
    let labels = [
        (CHANNEL, channel),
        (PAGE_START, start),
        (TRIGGER_TYPE, trigger),
    ];
    (TIME_TO_SEND.count_of(&labels), TIME_TO_SEND.sum_of(&labels))
}

fn lag_snapshot(channel: &str, schedule: &str, trigger: &str) -> (u64, f64) {
    let labels = [
        (CHANNEL, channel),
        (SCHEDULE, schedule),
        (TRIGGER_TYPE, trigger),
    ];
    (SEND_LAG.count_of(&labels), SEND_LAG.sum_of(&labels))
}

/// Creating an incident via `PgService` schedules an on-call run and stores its start moment in
/// Valkey (`record_created` normally, `monitor_data_received` inside `run_as_monitor_triggered`).
/// When `execute_pending_runs` delivers the page, `notification.time_to_send` records from that
/// trigger; when delivery fails, nothing is recorded and the Valkey timing key is cleaned up.
#[tokio::test]
async fn incident_creation_and_monitor_data_arrival_record_time_to_send() -> TestResult {
    let _guard = METRICS_GUARD.lock().await;
    let Some(w) = new_world(true).await? else {
        return Ok(());
    };
    let inc_table = find_table("Incident").ok_or("missing Incident table")?;
    let run_messages = RunMessageConfig::default();

    // Case A: direct incident creation with on-call policy -> `record_created`.
    let before_rc = tts_snapshot("email", "record_created", "incident");
    let before_lag = lag_snapshot("email", "escalation", "incident");
    let row_a: Map<String, Value> = json!({
        "projectId": PROJ,
        "title": "Direct outage",
        "description": "Created via API",
        "currentIncidentStateId": INC_STATE,
        "incidentSeverityId": INC_SEV,
        "onCallDutyPolicies": [{ "_id": POLICY }],
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let created_a = w
        .service
        .create(inc_table, row_a, &InteractionProps::root(), Vec::new())
        .await?;
    let inc_a_id = created_a
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?
        .to_string();
    let run_a_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByIncidentId" = $1::uuid"#,
    )
    .bind(&inc_a_id)
    .fetch_one(&w.pool)
    .await?;
    let stored_run_key = format!("{RUN_PAGE_START_CACHE_NAMESPACE}-{run_a_id}");
    assert!(
        w.cache.get(&stored_run_key).await?.is_some(),
        "record hook must store run page start in Valkey"
    );

    execute_pending_runs(
        ExecutePendingDeps {
            pool: &w.pool,
            cache: w.cache.as_ref(),
            oncall_store: Arc::clone(&w.store),
            dispatcher: Arc::clone(&w.dispatcher),
            run_message_config: &run_messages,
        },
        Utc::now(),
        &|| false,
    )
    .await?;
    on_their_way::finish().await;

    assert_eq!(w.transports.sent.lock().len(), 1);
    let after_rc = tts_snapshot("email", "record_created", "incident");
    assert_eq!(after_rc.0 - before_rc.0, 1);
    assert_eq!(
        lag_snapshot("email", "escalation", "incident").0 - before_lag.0,
        0
    );
    // Run page-start key was atomically taken.
    assert!(w.cache.get(&stored_run_key).await?.is_none());

    // Case B: monitor-triggered incident creation -> `monitor_data_received` timed from arrival.
    let before_mdr = tts_snapshot("email", "monitor_data_received", "incident");
    let received_at = Utc::now() - Duration::seconds(5);
    let row_b: Map<String, Value> = json!({
        "projectId": PROJ,
        "title": "Probe timeout",
        "description": "Monitor saw HTTP 500",
        "currentIncidentStateId": INC_STATE,
        "incidentSeverityId": INC_SEV,
        "onCallDutyPolicies": [{ "_id": POLICY }],
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let _created_b = timing::run_as_monitor_triggered(
        Some(received_at),
        w.service
            .create(inc_table, row_b, &InteractionProps::root(), Vec::new()),
    )
    .await?;

    execute_pending_runs(
        ExecutePendingDeps {
            pool: &w.pool,
            cache: w.cache.as_ref(),
            oncall_store: Arc::clone(&w.store),
            dispatcher: Arc::clone(&w.dispatcher),
            run_message_config: &run_messages,
        },
        Utc::now(),
        &|| false,
    )
    .await?;
    on_their_way::finish().await;

    let after_mdr = tts_snapshot("email", "monitor_data_received", "incident");
    assert_eq!(after_mdr.0 - before_mdr.0, 1);
    assert!(
        after_mdr.1 - before_mdr.1 >= 4_000.0,
        "expected >= 4000ms measured from monitor data arrival, got {}",
        after_mdr.1 - before_mdr.1
    );

    // Case C: provider refusal records nothing in `notification.time_to_send` and deletes Valkey key.
    *w.transports.fail_with.lock() = Some("SMTP 550 rejected".to_string());
    let before_fail_rc = tts_snapshot("email", "record_created", "incident");
    let row_c: Map<String, Value> = json!({
        "projectId": PROJ,
        "title": "Failed page",
        "description": "Mail provider down",
        "currentIncidentStateId": INC_STATE,
        "incidentSeverityId": INC_SEV,
        "onCallDutyPolicies": [{ "_id": POLICY }],
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let created_c = w
        .service
        .create(inc_table, row_c, &InteractionProps::root(), Vec::new())
        .await?;
    let inc_c_id = created_c
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?;
    execute_pending_runs(
        ExecutePendingDeps {
            pool: &w.pool,
            cache: w.cache.as_ref(),
            oncall_store: Arc::clone(&w.store),
            dispatcher: Arc::clone(&w.dispatcher),
            run_message_config: &run_messages,
        },
        Utc::now(),
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    let after_fail_rc = tts_snapshot("email", "record_created", "incident");
    assert_eq!(after_fail_rc.0 - before_fail_rc.0, 0);
    let failed_timeline_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "UserOnCallLogTimeline"
           WHERE "triggeredByIncidentId" = $1::uuid"#,
    )
    .bind(inc_c_id)
    .fetch_one(&w.pool)
    .await?;
    assert!(
        w.cache
            .get(&format!(
                "{PAGE_START_CACHE_NAMESPACE}-{failed_timeline_id}"
            ))
            .await?
            .is_none(),
        "failed send must clean up its Valkey page-start key"
    );

    Ok(())
}

/// Held runs waking at `pagingStartsAt`, page-again after ack timeout (clamped by policy
/// `updatedAt`), and direct pages all record `notification.time_to_send` with
/// `notification.page.start="page_started"`.
#[tokio::test]
async fn held_run_page_again_and_direct_page_record_page_started_time_to_send() -> TestResult {
    let _guard = METRICS_GUARD.lock().await;
    let Some(w) = new_world(true).await? else {
        return Ok(());
    };
    let run_messages = RunMessageConfig::default();

    // Case A: held Waiting run waking 12s after `pagingStartsAt`.
    let held_run_id = Uuid::new_v4();
    let paging_starts_at = Utc::now() - Duration::seconds(12);
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
               "userNotificationEventType", "status", "statusMessage", "pagingStartsAt",
               "version", "createdAt", "updatedAt"
           )
           VALUES (
               $1, $2::uuid, $3::uuid, $4::uuid,
               'Incident Created', 'Waiting', 'Held until working hours.', $5,
               1, now() - interval '1 hour', now() - interval '1 hour'
           )"#,
    )
    .bind(held_run_id)
    .bind(PROJ)
    .bind(POLICY)
    .bind(INC_1)
    .bind(paging_starts_at)
    .execute(&w.pool)
    .await?;

    let before_held = tts_snapshot("email", "page_started", "incident");
    execute_pending_runs(
        ExecutePendingDeps {
            pool: &w.pool,
            cache: w.cache.as_ref(),
            oncall_store: Arc::clone(&w.store),
            dispatcher: Arc::clone(&w.dispatcher),
            run_message_config: &run_messages,
        },
        Utc::now(),
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    let after_held = tts_snapshot("email", "page_started", "incident");
    assert_eq!(after_held.0 - before_held.0, 1);
    assert!(
        after_held.1 - before_held.1 >= 10_000.0,
        "held run must time from pagingStartsAt (12s ago), got {}ms",
        after_held.1 - before_held.1
    );

    // Complete Case A's run so Case B's page-again is not skipped due to an active run.
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "status" = 'Completed' WHERE "_id" = $1"#,
    )
    .bind(held_run_id)
    .execute(&w.pool)
    .await?;

    // Case B: page again after ack timeout, clamped to policy `updatedAt` (10s ago, not 5m ago).
    let ack_state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "projectId", "name", "slug", "color", "order",
               "isCreatedState", "isAcknowledgedState", "isResolvedState",
               "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2::uuid, 'Acknowledged', 'acknowledged-t1', '#f59e0b', 2, false, true, false, 1, 'System', now(), now())"#,
    )
    .bind(ack_state_id)
    .bind(PROJ)
    .execute(&w.pool)
    .await?;
    sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $2 WHERE "_id" = $1::uuid"#)
        .bind(INC_1)
        .bind(ack_state_id)
        .execute(&w.pool)
        .await?;
    let now = Utc::now();
    let policy_updated_at = now - Duration::seconds(10);
    let clock_started_at = now - Duration::minutes(20);
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicy"
           SET "acknowledgementTimeoutInMinutes" = 15,
               "updatedAt" = $2
           WHERE "_id" = $1::uuid"#,
    )
    .bind(POLICY)
    .bind(policy_updated_at)
    .execute(&w.pool)
    .await?;
    let acked_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
               "userNotificationEventType", "status", "statusMessage",
               "acknowledgedByUserId", "acknowledgedAt",
               "acknowledgementTimeoutStartedAt", "pageAgainNumber",
               "lastExecutedEscalationRuleId", "lastExecutedEscalationRuleOrder",
               "version", "createdAt", "updatedAt"
           )
           VALUES (
               $1, $2::uuid, $3::uuid, $4::uuid,
               'Incident Created', 'Acknowledged', 'Acknowledged',
               $5::uuid, $6, $6, 0, $7::uuid, 1,
               1, $6, $6
           )"#,
    )
    .bind(acked_run_id)
    .bind(PROJ)
    .bind(POLICY)
    .bind(INC_1)
    .bind(ADA)
    .bind(clock_started_at)
    .bind(RULE_1)
    .execute(&w.pool)
    .await?;

    let before_pa = tts_snapshot("email", "page_started", "incident");
    let pa_report = page_again_after_ack_timeout(
        PageAgainDeps {
            pool: &w.pool,
            cache: w.cache.as_ref(),
            oncall_store: Arc::clone(&w.store),
            dispatcher: Arc::clone(&w.dispatcher),
            run_message_config: &run_messages,
        },
        Utc::now(),
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    assert_eq!(pa_report.paged_again, 1, "{pa_report:?}");
    let after_pa = tts_snapshot("email", "page_started", "incident");
    assert_eq!(after_pa.0 - before_pa.0, 1);
    let pa_ms = after_pa.1 - before_pa.1;
    assert!(
        (8_000.0..60_000.0).contains(&pa_ms),
        "page-again should time from policy.updatedAt (~10s), not 5m ago; got {pa_ms}ms"
    );

    // Case C: direct page records `page_started`.
    let before_dp = tts_snapshot("email", "page_started", "incident");
    let dp = w
        .engine
        .start_direct_page(DirectPageRequest {
            project_id: PROJ.to_string(),
            about: DirectPageAbout::Incident {
                id: INC_1.to_string(),
            },
            title: "API Outage".to_string(),
            targets: DirectPageTargets {
                user_ids: vec![GRACE.to_string()],
                team_ids: Vec::new(),
                schedule_ids: Vec::new(),
            },
            asked: DirectPageAsk::default(),
            workflow: None,
            is_observer_page: false,
        })
        .await?;
    on_their_way::finish().await;
    assert_eq!(dp.outcome.paged.len(), 1);
    let after_dp = tts_snapshot("email", "page_started", "incident");
    assert_eq!(after_dp.0 - before_dp.0, 1);
    Ok(())
}

/// On-call pages sent to a `CustomNotificationChannel` attach `notification.custom_channel.id`
/// and `notification.custom_channel.name` across `SEND_COUNT`, `SEND_DURATION`, and
/// `TIME_TO_SEND`.
#[tokio::test]
async fn custom_channel_on_call_page_labels_send_and_time_to_send_metrics() -> TestResult {
    let _guard = METRICS_GUARD.lock().await;
    let Some(w) = new_world(true).await? else {
        return Ok(());
    };
    let channel_id = Uuid::new_v4();
    let webhook_url = format!("{}/custom-channel/oncall", w.webhook_base);
    let table =
        find_table("CustomNotificationChannel").ok_or("missing CustomNotificationChannel")?;
    let row: Map<String, Value> = json!({
        "_id": channel_id,
        "projectId": PROJ,
        "name": "PagerBridge",
        "webhookUrl": webhook_url,
        "secret": "bridge-secret",
        "isEnabled": true,
        "pageEveryoneByDefault": false,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    w.service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;

    // Replace Ada's email rule with a CustomNotificationChannel rule at 0 minutes.
    sqlx::query(r#"DELETE FROM "UserNotificationRule" WHERE "userId" = $1::uuid"#)
        .bind(ADA)
        .execute(&w.pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" (
               "_id", "projectId", "userId", "ruleType", "incidentSeverityId",
               "customNotificationChannelId", "notifyAfterMinutes", "isOptOut",
               "version", "createdAt", "updatedAt"
           )
           VALUES (
               gen_random_uuid(), $1::uuid, $2::uuid,
               'When incident on-call policy is executed', $3::uuid,
               $4, 0, false, 1, now(), now()
           )"#,
    )
    .bind(PROJ)
    .bind(ADA)
    .bind(INC_SEV)
    .bind(channel_id)
    .execute(&w.pool)
    .await?;

    let cid_str = channel_id.to_string();
    let send_labels = [
        (CHANNEL, "custom_channel"),
        (PROVIDER, "custom_channel"),
        (PROVIDER_CONFIG, "global"),
        (ON_CALL_PAGE, "true"),
        (OUTCOME, "success"),
        (CUSTOM_CHANNEL_ID, cid_str.as_str()),
        (CUSTOM_CHANNEL_NAME, "PagerBridge"),
    ];
    let tts_labels = [
        (CHANNEL, "custom_channel"),
        (PAGE_START, "page_started"),
        (TRIGGER_TYPE, "incident"),
        (CUSTOM_CHANNEL_ID, cid_str.as_str()),
        (CUSTOM_CHANNEL_NAME, "PagerBridge"),
    ];
    let before_count = SEND_COUNT.sum_of(&send_labels);
    let before_dur = SEND_DURATION.count_of(&send_labels);
    let before_tts = TIME_TO_SEND.count_of(&tts_labels);

    let (_log, outcome) = w
        .engine
        .start_execution(StartExecutionRequest {
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: INC_1.to_string(),
            trigger_title: "API Outage".to_string(),
            is_test_page: false,
        })
        .await?;
    on_their_way::finish().await;
    assert_eq!(outcome.paged_user_ids, vec![ADA.to_string()]);
    assert_eq!(*w.webhook_hits.lock(), vec!["/custom-channel/oncall"]);

    assert_eq!(SEND_COUNT.sum_of(&send_labels) - before_count, 1.0);
    assert_eq!(SEND_DURATION.count_of(&send_labels) - before_dur, 1);
    assert_eq!(TIME_TO_SEND.count_of(&tts_labels) - before_tts, 1);
    Ok(())
}

/// Later escalation levels (`escalation`), policy repeats (`policy_repeat`), delayed user
/// notification rules (`rule_wait` including the `rules_checked_at` clamp), and repeating push
/// rules (`repeat`) all record `notification.send.lag` with their exact schedule values.
#[tokio::test]
async fn escalation_policy_repeat_delayed_rule_and_push_repeat_record_send_lag() -> TestResult {
    let _guard = METRICS_GUARD.lock().await;
    let Some(w) = new_world(true).await? else {
        return Ok(());
    };
    let run_messages = RunMessageConfig::default();

    // Enable 1 policy repeat so Level 2 wraps around to Level 1 on the second advance.
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicy"
           SET "repeatPolicyIfNoOneAcknowledges" = true,
               "repeatPolicyIfNoOneAcknowledgesNoOfTimes" = 1
           WHERE "_id" = $1::uuid"#,
    )
    .bind(POLICY)
    .execute(&w.pool)
    .await?;

    // Case A: Executing run on Level 1 due 8s ago -> advances to Level 2 (`escalation`).
    let run_id = Uuid::new_v4();
    let l1_executed_at = Utc::now() - Duration::minutes(10) - Duration::seconds(8);
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
               "userNotificationEventType", "status", "statusMessage",
               "lastExecutedEscalationRuleId", "lastExecutedEscalationRuleOrder",
               "lastEscalationRuleExecutedAt", "executeNextEscalationRuleInMinutes",
               "onCallPolicyExecutionRepeatCount", "version", "createdAt", "updatedAt"
           )
           VALUES (
               $1, $2::uuid, $3::uuid, $4::uuid,
               'Incident Created', 'Executing', 'First escalation rule executed...',
               $5::uuid, 1, $6, 10, 1, 1, $6, $6
           )"#,
    )
    .bind(run_id)
    .bind(PROJ)
    .bind(POLICY)
    .bind(INC_1)
    .bind(RULE_1)
    .bind(l1_executed_at)
    .execute(&w.pool)
    .await?;

    let before_esc = lag_snapshot("email", "escalation", "incident");
    execute_pending_runs(
        ExecutePendingDeps {
            pool: &w.pool,
            cache: w.cache.as_ref(),
            oncall_store: Arc::clone(&w.store),
            dispatcher: Arc::clone(&w.dispatcher),
            run_message_config: &run_messages,
        },
        Utc::now(),
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    let after_esc = lag_snapshot("email", "escalation", "incident");
    assert_eq!(after_esc.0 - before_esc.0, 1);
    assert!(
        after_esc.1 - before_esc.1 >= 6_000.0,
        "escalation lag should measure from lastExecuted + 10m (8s ago), got {}ms",
        after_esc.1 - before_esc.1
    );

    // Case B: Move Level 2's executed timestamp 10m+6s into the past -> wraps to Level 1 (`policy_repeat`).
    let l2_executed_at = Utc::now() - Duration::minutes(10) - Duration::seconds(6);
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "lastEscalationRuleExecutedAt" = $2,
               "executeNextEscalationRuleInMinutes" = 10
           WHERE "_id" = $1"#,
    )
    .bind(run_id)
    .bind(l2_executed_at)
    .execute(&w.pool)
    .await?;

    let before_pr = lag_snapshot("email", "policy_repeat", "incident");
    execute_pending_runs(
        ExecutePendingDeps {
            pool: &w.pool,
            cache: w.cache.as_ref(),
            oncall_store: Arc::clone(&w.store),
            dispatcher: Arc::clone(&w.dispatcher),
            run_message_config: &run_messages,
        },
        Utc::now(),
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    let after_pr = lag_snapshot("email", "policy_repeat", "incident");
    assert_eq!(after_pr.0 - before_pr.0, 1);
    assert!(
        after_pr.1 - before_pr.1 >= 4_000.0,
        "policy_repeat lag should measure from due moment (6s ago), got {}ms",
        after_pr.1 - before_pr.1
    );

    // Stop the run from interfering with Case C/D/E.
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "status" = 'Completed' WHERE "_id" = $1"#,
    )
    .bind(run_id)
    .execute(&w.pool)
    .await?;

    // Case C: Delayed UserNotificationRule (`notifyAfterMinutes = 5`) -> `rule_wait`.
    let ada_email_id: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "UserEmail" WHERE "userId" = $1::uuid LIMIT 1"#)
            .bind(ADA)
            .fetch_one(&w.pool)
            .await?;
    sqlx::query(r#"DELETE FROM "UserNotificationRule" WHERE "userId" = $1::uuid"#)
        .bind(ADA)
        .execute(&w.pool)
        .await?;
    let delayed_rule_id = Uuid::new_v4();
    let later_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" (
               "_id", "projectId", "userId", "ruleType", "incidentSeverityId",
               "userEmailId", "notifyAfterMinutes", "isOptOut", "version", "createdAt", "updatedAt"
           )
           VALUES
               ($1, $3::uuid, $4::uuid, 'When incident on-call policy is executed', $5::uuid, $6, 5, false, 1, now(), now()),
               ($2, $3::uuid, $4::uuid, 'When incident on-call policy is executed', $5::uuid, $6, 60, false, 1, now(), now())"#,
    )
    .bind(delayed_rule_id)
    .bind(later_rule_id)
    .bind(PROJ)
    .bind(ADA)
    .bind(INC_SEV)
    .bind(ada_email_id)
    .execute(&w.pool)
    .await?;

    let exec_tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" (
               "_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
               "onCallDutyPolicyEscalationRuleId", "userNotificationEventType",
               "triggeredByIncidentId", "status", "statusMessage", "version", "createdAt", "updatedAt"
           )
           VALUES (
               $1, $2::uuid, $3::uuid, $4, $5::uuid, 'Incident Created',
               $6::uuid, 'Notification Sent', 'Sent', 1, now(), now()
           )"#,
    )
    .bind(exec_tl_id)
    .bind(PROJ)
    .bind(POLICY)
    .bind(run_id)
    .bind(RULE_1)
    .bind(INC_1)
    .execute(&w.pool)
    .await?;

    let uocl_c = Uuid::new_v4();
    let created_c = Utc::now() - Duration::minutes(5) - Duration::seconds(9);
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" (
               "_id", "projectId", "userId", "onCallDutyPolicyId",
               "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
               "onCallDutyPolicyEscalationRuleId", "userNotificationEventType",
               "triggeredByIncidentId", "status", "statusMessage", "executedNotificationRules",
               "version", "createdAt", "updatedAt"
           )
           VALUES (
               $1, $2::uuid, $3::uuid, $4::uuid, $5, $6, $7::uuid, 'Incident Created',
               $8::uuid, 'Executing', 'Executing rules', '{}'::jsonb, 1, $9, $9
           )"#,
    )
    .bind(uocl_c)
    .bind(PROJ)
    .bind(ADA)
    .bind(POLICY)
    .bind(run_id)
    .bind(exec_tl_id)
    .bind(RULE_1)
    .bind(INC_1)
    .bind(created_c)
    .execute(&w.pool)
    .await?;

    let before_rw = lag_snapshot("email", "rule_wait", "incident");
    let rep_c = execute_pending_user_on_call_logs(
        UserOnCallPendingDeps {
            pool: &w.pool,
            service: &w.service,
            cache: w.cache.as_ref(),
            dispatcher: &w.live,
        },
        Utc::now(),
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    assert_eq!(rep_c.rules_dispatched, 1, "{rep_c:?}");
    let after_rw = lag_snapshot("email", "rule_wait", "incident");
    assert_eq!(after_rw.0 - before_rw.0, 1);
    assert!(
        after_rw.1 - before_rw.1 >= 7_000.0,
        "rule_wait lag should measure from createdAt + 5m (9s ago), got {}ms",
        after_rw.1 - before_rw.1
    );

    // Case D: Adding a new 2-minute rule AFTER the previous tick checked `uocl_c` clamps its due
    // time to `rules_checked_at` (not `createdAt + 2m`, which was >3 minutes ago!).
    let newly_added_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" (
               "_id", "projectId", "userId", "ruleType", "incidentSeverityId",
               "userEmailId", "notifyAfterMinutes", "isOptOut", "version", "createdAt", "updatedAt"
           )
           VALUES (
               $1, $2::uuid, $3::uuid, 'When incident on-call policy is executed',
               $4::uuid, $5, 2, false, 1, now(), now()
           )"#,
    )
    .bind(newly_added_rule)
    .bind(PROJ)
    .bind(ADA)
    .bind(INC_SEV)
    .bind(ada_email_id)
    .execute(&w.pool)
    .await?;

    let before_clamped = lag_snapshot("email", "rule_wait", "incident");
    let rep_d = execute_pending_user_on_call_logs(
        UserOnCallPendingDeps {
            pool: &w.pool,
            service: &w.service,
            cache: w.cache.as_ref(),
            dispatcher: &w.live,
        },
        Utc::now(),
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    assert_eq!(rep_d.rules_dispatched, 1, "{rep_d:?}");
    let after_clamped = lag_snapshot("email", "rule_wait", "incident");
    assert_eq!(after_clamped.0 - before_clamped.0, 1);
    assert!(
        after_clamped.1 - before_clamped.1 < 30_000.0,
        "newly added rule must clamp lag to rules_checked_at (<30s), got {}ms",
        after_clamped.1 - before_clamped.1
    );

    // Complete `uocl_c` before Case E.
    sqlx::query(r#"UPDATE "UserOnCallLog" SET "status" = 'Completed' WHERE "_id" = $1"#)
        .bind(uocl_c)
        .execute(&w.pool)
        .await?;

    // Case E: Repeating push rule (`repeatEveryMinutes = 5`, execution 0 already sent) -> `repeat`.
    let push_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserPush" (
               "_id", "projectId", "userId", "deviceToken", "deviceType", "deviceName",
               "isVerified", "version", "createdAt", "updatedAt"
           )
           VALUES ($1, $2::uuid, $3::uuid, 'ExponentPushToken[repeat-test]', 'iOS', 'Ada Phone', true, 1, now(), now())"#,
    )
    .bind(push_id)
    .bind(PROJ)
    .bind(ADA)
    .execute(&w.pool)
    .await?;
    sqlx::query(r#"DELETE FROM "UserNotificationRule" WHERE "userId" = $1::uuid"#)
        .bind(ADA)
        .execute(&w.pool)
        .await?;
    let repeat_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" (
               "_id", "projectId", "userId", "ruleType", "incidentSeverityId",
               "userPushId", "notifyAfterMinutes", "repeatEveryMinutes", "isOptOut",
               "version", "createdAt", "updatedAt"
           )
           VALUES (
               $1, $2::uuid, $3::uuid, 'When incident on-call policy is executed',
               $4::uuid, $5, 0, 5, false, 1, now(), now()
           )"#,
    )
    .bind(repeat_rule_id)
    .bind(PROJ)
    .bind(ADA)
    .bind(INC_SEV)
    .bind(push_id)
    .execute(&w.pool)
    .await?;

    let uocl_e = Uuid::new_v4();
    let created_e = Utc::now() - Duration::minutes(5) - Duration::seconds(7);
    let already_executed = json!({ repeat_rule_id.to_string(): created_e.to_rfc3339() });
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" (
               "_id", "projectId", "userId", "onCallDutyPolicyId",
               "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
               "onCallDutyPolicyEscalationRuleId", "userNotificationEventType",
               "triggeredByIncidentId", "status", "statusMessage", "executedNotificationRules",
               "version", "createdAt", "updatedAt"
           )
           VALUES (
               $1, $2::uuid, $3::uuid, $4::uuid, $5, $6, $7::uuid, 'Incident Created',
               $8::uuid, 'Executing', 'Executing rules', $9, 1, $10, $10
           )"#,
    )
    .bind(uocl_e)
    .bind(PROJ)
    .bind(ADA)
    .bind(POLICY)
    .bind(run_id)
    .bind(exec_tl_id)
    .bind(RULE_1)
    .bind(INC_1)
    .bind(already_executed)
    .bind(created_e)
    .execute(&w.pool)
    .await?;

    let before_rep = lag_snapshot("push", "repeat", "incident");
    let rep_e = execute_pending_user_on_call_logs(
        UserOnCallPendingDeps {
            pool: &w.pool,
            service: &w.service,
            cache: w.cache.as_ref(),
            dispatcher: &w.live,
        },
        Utc::now(),
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    assert_eq!(rep_e.rules_dispatched, 1, "{rep_e:?}");
    assert_eq!(*w.expo_hits.lock(), 1);
    let after_rep = lag_snapshot("push", "repeat", "incident");
    assert_eq!(after_rep.0 - before_rep.0, 1);
    assert!(
        after_rep.1 - before_rep.1 >= 5_000.0,
        "push repeat lag should measure from createdAt + 5m (7s ago), got {}ms",
        after_rep.1 - before_rep.1
    );

    Ok(())
}

/// Creating a `UserOnCallLogTimeline` row through `PgService` remembers its page start in Valkey,
/// and updating its `status` to `"Sent"` atomically takes it and records `notification.time_to_send`
/// at most once.
#[tokio::test]
async fn crud_timeline_update_to_sent_takes_valkey_timing_at_most_once() -> TestResult {
    let _guard = METRICS_GUARD.lock().await;
    let Some(w) = new_world(true).await? else {
        return Ok(());
    };
    let email_id: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "UserEmail" WHERE "userId" = $1::uuid LIMIT 1"#)
            .bind(ADA)
            .fetch_one(&w.pool)
            .await?;
    let run_id = Uuid::new_v4();
    let exec_tl_id = Uuid::new_v4();
    let uocl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
               "userNotificationEventType", "status", "statusMessage", "version", "createdAt", "updatedAt"
           )
           VALUES ($1, $2::uuid, $3::uuid, $4::uuid, 'Incident Created', 'Executing', 'Exec', 1, now(), now())"#,
    )
    .bind(run_id)
    .bind(PROJ)
    .bind(POLICY)
    .bind(INC_1)
    .execute(&w.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" (
               "_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
               "onCallDutyPolicyEscalationRuleId", "userNotificationEventType",
               "triggeredByIncidentId", "status", "statusMessage", "version", "createdAt", "updatedAt"
           )
           VALUES ($1, $2::uuid, $3::uuid, $4, $5::uuid, 'Incident Created', $6::uuid, 'Notification Sent', 'Sent', 1, now(), now())"#,
    )
    .bind(exec_tl_id)
    .bind(PROJ)
    .bind(POLICY)
    .bind(run_id)
    .bind(RULE_1)
    .bind(INC_1)
    .execute(&w.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" (
               "_id", "projectId", "userId", "onCallDutyPolicyId",
               "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
               "onCallDutyPolicyEscalationRuleId", "userNotificationEventType",
               "triggeredByIncidentId", "status", "statusMessage", "version", "createdAt", "updatedAt"
           )
           VALUES ($1, $2::uuid, $3::uuid, $4::uuid, $5, $6, $7::uuid, 'Incident Created', $8::uuid, 'Executing', 'Exec', 1, now(), now())"#,
    )
    .bind(uocl_id)
    .bind(PROJ)
    .bind(ADA)
    .bind(POLICY)
    .bind(run_id)
    .bind(exec_tl_id)
    .bind(RULE_1)
    .bind(INC_1)
    .execute(&w.pool)
    .await?;

    let tl_table = find_table("UserOnCallLogTimeline").ok_or("missing UserOnCallLogTimeline")?;
    let started_at = Utc::now() - Duration::seconds(4);
    let create_row: Map<String, Value> = json!({
        "projectId": PROJ,
        "userId": ADA,
        "userNotificationLogId": uocl_id,
        "onCallDutyPolicyId": POLICY,
        "onCallDutyPolicyExecutionLogId": run_id,
        "onCallDutyPolicyExecutionLogTimelineId": exec_tl_id,
        "onCallDutyPolicyEscalationRuleId": RULE_1,
        "userNotificationEventType": "Incident Created",
        "triggeredByIncidentId": INC_1,
        "userEmailId": email_id,
        "status": "Sending",
        "statusMessage": "Sending email.",
    })
    .as_object()
    .cloned()
    .unwrap_or_default();

    let created = timing::run_in_page_start(
        PageStartMoment {
            started_at,
            start: PageStartKind::RecordCreated,
        },
        w.service
            .create(tl_table, create_row, &InteractionProps::root(), Vec::new()),
    )
    .await?;
    let tl_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?
        .to_string();

    let before = tts_snapshot("email", "record_created", "incident");
    let query: Map<String, Value> = json!({ "_id": tl_id })
        .as_object()
        .cloned()
        .unwrap_or_default();
    let update_data: Map<String, Value> = json!({
        "status": "Sent",
        "statusMessage": "Sent.",
    })
    .as_object()
    .cloned()
    .unwrap_or_default();

    w.service
        .update_by(
            tl_table,
            UpdateBy::new(query.clone(), update_data.clone(), InteractionProps::root()),
        )
        .await?;
    let after_first = tts_snapshot("email", "record_created", "incident");
    assert_eq!(after_first.0 - before.0, 1);
    assert!(after_first.1 - before.1 >= 3_000.0);

    // Second update to Sent must NOT record again (Valkey key already taken).
    w.service
        .update_by(
            tl_table,
            UpdateBy::new(query, update_data, InteractionProps::root()),
        )
        .await?;
    let after_second = tts_snapshot("email", "record_created", "incident");
    assert_eq!(after_second.0 - after_first.0, 0);
    Ok(())
}
