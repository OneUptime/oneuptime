//! Live PostgreSQL and loopback HTTP tests for AI billing persistence, project-owner emails,
//! operator Slack alerts, billing failures told of once a day, and atomic PG notice claims
//! (`#13950`, `#14195`, `#14281`), which say that the owners are owed an email until they have it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, Method, Request, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{TimeZone, Utc};
use ou_ai::agentic::LlmCompletionBackend;
use ou_ai::billing::{AiBilling, AiCreditCharger, ChargeError, CustomerCharge, RechargeGuard};
use ou_ai::daily_limits::ProjectAiDailyLimit;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::llm::{
    LLMCompletionRequest, LLMCompletionResponse, LLMProviderConfig, LLMUsage, LlmError, LlmType,
    StopReason,
};
use ou_ai::notifications::{
    billing_failure_notice_throttle_key, format_reset_timestamp_utc,
    AiAutoRechargeFailedOwnerNotice, AiBalanceRechargeOwnerNotice, AiCreditsUsedUpOwnerNotice,
    AiNotificationSender, HttpOperatorSlackSender, OperatorSlackMessage, OperatorSlackNotice,
    ProjectAiDailyLimitOwnerNotice, RecordingAiNotificationSender,
    PROJECT_AI_AUTO_RECHARGE_COULD_NOT_ADD_OWNER_SENTENCE, PROJECT_AI_BALANCE_OWNER_SENTENCE,
    PROJECT_AI_CREDITS_USED_UP_OWNER_FREQUENCY_SENTENCE, PROJECT_AI_CREDITS_USED_UP_OWNER_SENTENCE,
    PROJECT_AI_DAILY_LIMIT_OWNER_FREQUENCY_SENTENCE,
};
use ou_ai::owner_notices::{
    self, AiCreditsUsedUpNotice, AiDailyLimitNotice, AiRechargeFailedNotice,
};
use ou_ai::pipelines::{
    build_test_pipelines_router_without_auth, AiState, ClosedLoopEventNotification,
    ClosedLoopEventPublisher, CodeFixTaskRecord,
};
use ou_ai::service::{AiLogRequest, AiService, ProjectLlm};
use ou_ai::store::pg::{add_ai_credits, PgAiStore};
use ou_ai::store::{
    AiLogStore, LlmLogRecord, LlmLogStatus, LlmProviderStore, ProjectAiRow, ProjectAiStore,
    ProjectBillingDetails,
};
use ou_ai::usage::AiUsage;
use ou_billing::BalanceRecharged;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::escape::escape_html;
use ou_config::EnvSource;
use ou_db_pg::testing::owed_notices;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::test_mail::TestMail;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::owed_notices::Notice;
use ou_workers::testing::run_owed_notices;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tokio::net::TcpListener;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DASHBOARD_URL: &str = "https://oneuptime.example.com/dashboard";

#[derive(Debug, Clone)]
enum ChargerBehavior {
    Succeed,
    NoPaymentMethods,
    RefuseCard(String),
    RefuseMarketplace(String),
}

#[derive(Debug)]
struct ScriptedCharger {
    behavior: Mutex<ChargerBehavior>,
    calls: AtomicUsize,
}

impl ScriptedCharger {
    fn new(behavior: ChargerBehavior) -> Self {
        Self {
            behavior: Mutex::new(behavior),
            calls: AtomicUsize::new(0),
        }
    }

    fn set_behavior(&self, behavior: ChargerBehavior) {
        *self.behavior.lock() = behavior;
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl AiCreditCharger for ScriptedCharger {
    async fn record_marketplace_recharge(
        &self,
        _project_id: Uuid,
        _amount_in_usd: f64,
        _is_automatic: bool,
    ) -> Result<BalanceRecharged, ChargeError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match self.behavior.lock().clone() {
            ChargerBehavior::RefuseMarketplace(msg) => Err(ChargeError::Refused(msg)),
            _ => Ok(BalanceRecharged::Charged),
        }
    }

    async fn has_payment_methods(&self, _customer_id: Option<&str>) -> Result<bool, ChargeError> {
        Ok(!matches!(
            *self.behavior.lock(),
            ChargerBehavior::NoPaymentMethods
        ))
    }

    async fn charge_customer(
        &self,
        _charge: &CustomerCharge,
    ) -> Result<BalanceRecharged, ChargeError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match self.behavior.lock().clone() {
            ChargerBehavior::RefuseCard(msg) => Err(ChargeError::Refused(msg)),
            _ => Ok(BalanceRecharged::Charged),
        }
    }
}

#[derive(Debug)]
struct StaticLlmBackend {
    usage: LLMUsage,
}

#[async_trait]
impl LlmCompletionBackend for StaticLlmBackend {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        Ok(LLMCompletionResponse {
            content: "ok".to_string(),
            usage: Some(self.usage.clone()),
            model_name: Some("gpt-4o".to_string()),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            reasoning: None,
        })
    }
}

fn service_on(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ["ai", "notify", "tests"].join("-"),
            hooks: PgHookRegistry::new(),
            ..PgServiceConfig::default()
        },
    ))
}

fn pg_store_on(pool: &PgPool) -> Arc<PgAiStore> {
    Arc::new(PgAiStore::new(pool.clone(), service_on(pool)))
}

/// The workers' jobs that tell a project's owners, with the mail server and the claims they use.
struct Workers {
    pool: PgPool,
    jobs: DomainExecutorRegistry,
    mail: TestMail,
    claims: Arc<LocalCacheBackend>,
}

impl Workers {
    fn on(pool: &PgPool) -> Self {
        let service = service_on(pool);
        let mail = TestMail::default();
        let claims = Arc::new(LocalCacheBackend::new(100));
        let settings = [
            ("HOST", "oneuptime.example.com"),
            ("HTTP_PROTOCOL", "https"),
        ];
        let deps = ExecutorDeps::new(pool.clone(), Arc::clone(&service), claims.clone())
            .with_env(EnvSource::from_pairs(settings))
            .with_billing_enabled(true)
            .with_claims(claims.clone())
            .with_mail_service(mail.service(service));
        let mut jobs = DomainExecutorRegistry::ported_only();
        owner_notices::register_executors(&mut jobs, &deps);
        Self {
            pool: pool.clone(),
            jobs,
            mail,
            claims,
        }
    }

    /// Tells the owners what they are owed now: how many notices could not be told.
    async fn tell_owners(&self) -> Result<usize, String> {
        let failures = run_owed_notices(&self.jobs, &self.pool).await?;
        Ok(failures.len())
    }

    /// The subjects of the emails that the owner has, the first first.
    fn told(&self) -> Vec<String> {
        let emails = self.mail.taken().into_iter();
        emails
            .map(|(to, subject)| {
                assert_eq!(to, "owner@acme.test");
                subject
            })
            .collect()
    }

    /// What the last email says.
    fn last_email(&self) -> String {
        self.mail.bodies().pop().unwrap_or_default()
    }
}

/// Whether the project is marked as told of a recharge that failed.
async fn is_told_of_a_failed_recharge(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "failedAiBalanceChargeNotificationSentToOwners" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
}

async fn insert_user(pool: &PgPool, id: Uuid, email: &str, name: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(id)
    .bind(email)
    .bind(name)
    .bind(format!("user-{id}"))
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_project_with_owner(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    ai: &ProjectAiRow,
    billing: &ProjectBillingDetails,
    owner_id: Uuid,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" (
            "_id", "version", "name", "slug",
            "enableAi", "aiCurrentBalanceInUSDCents",
            "enableAutoRechargeAiBalance", "autoAiRechargeByBalanceInUSD",
            "autoRechargeAiWhenCurrentBalanceFallsInUSD",
            "lowAiBalanceNotificationSentToOwners",
            "aiDailyTokenLimit", "aiDailySpendLimitInUSD",
            "aiDailyTokenLimitReachedAt", "aiDailySpendLimitReachedAt",
            "paymentProviderCustomerId", "billingMarketplace",
            "createdOwnerName", "createdOwnerEmail",
            "failedAiBalanceChargeNotificationSentToOwners",
            "notEnabledAiNotificationSentToOwners"
        ) VALUES (
            $1, 1, $2, $3,
            $4, $5,
            $6, $7,
            $8,
            $9,
            $10, $11,
            $12, $13,
            $14, $15,
            $16, $17,
            false, false
        )"#,
    )
    .bind(project_id)
    .bind(name)
    .bind(format!("proj-{project_id}"))
    .bind(ai.enable_ai)
    .bind(i32::try_from(ai.ai_current_balance_in_usd_cents)?)
    .bind(ai.enable_auto_recharge_ai_balance)
    .bind(i32::try_from(ai.auto_ai_recharge_by_balance_in_usd)?)
    .bind(i32::try_from(
        ai.auto_recharge_ai_when_current_balance_falls_in_usd,
    )?)
    .bind(ai.low_ai_balance_notification_sent_to_owners)
    .bind(ai.ai_daily_token_limit.map(i32::try_from).transpose()?)
    .bind(
        ai.ai_daily_spend_limit_in_usd
            .map(i32::try_from)
            .transpose()?,
    )
    .bind(ai.ai_daily_token_limit_reached_at)
    .bind(ai.ai_daily_spend_limit_reached_at)
    .bind(billing.payment_provider_customer_id.clone())
    .bind(billing.billing_marketplace.clone())
    .bind(billing.created_owner_name.clone())
    .bind(billing.created_owner_email.clone())
    .execute(pool)
    .await?;

    add_team_permission_member(pool, project_id, owner_id, "ProjectOwner", true, false).await?;
    Ok(())
}

async fn add_team_permission_member(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    permission: &str,
    accepted: bool,
    is_block: bool,
) -> TestResult {
    let team_id = Uuid::new_v4();
    let perm_id = Uuid::new_v4();
    let member_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("Team-{team_id}"))
    .bind(format!("team-{team_id}"))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission") VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(perm_id)
    .bind(project_id)
    .bind(team_id)
    .bind(permission)
    .bind(is_block)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(member_id)
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .bind(accepted)
    .execute(pool)
    .await?;

    Ok(())
}

async fn insert_global_billable_provider(
    pool: &PgPool,
    provider_id: Uuid,
    cost_per_million_cents: i32,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (
            "_id", "version", "name", "slug", "llmType", "modelName",
            "isGlobalLlm", "isDefault", "costPerMillionTokensInUSDCents"
        ) VALUES ($1, 1, 'Global GPT', $2, 'OpenAI', 'gpt-4o', true, true, $3)"#,
    )
    .bind(provider_id)
    .bind(format!("global-gpt-{provider_id}"))
    .bind(cost_per_million_cents)
    .execute(pool)
    .await?;
    Ok(())
}

#[test]
fn owner_notice_wording_and_operator_slack_escaping_match_node() -> TestResult {
    let project_id = Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888);

    // Manual recharge email wording (card vs marketplace).
    assert_eq!(
        AiBalanceRechargeOwnerNotice::subject(Some("Acme & Co")),
        "AI Balance Recharge Successful for project - Acme & Co"
    );
    let recharged = AiBalanceRechargeOwnerNotice::message;
    assert_eq!(
        recharged(Some("Acme <EU> & Co"), 25.0, 3_000, Some("AWS")).as_str(),
        "We have successfully recharged your AI balance for project - Acme &lt;EU&gt; &amp; Co by 25\u{00A0}USD. Your current balance is 30\u{00A0}USD. It is billed through AWS Marketplace."
    );
    assert_eq!(
        recharged(Some("Acme"), 25.5, 3_050, None).as_str(),
        "We have successfully recharged your AI balance for project - Acme by 25.5\u{00A0}USD. Your current balance is 30.5\u{00A0}USD."
    );

    // Operator Slack refill text escapes mrkdwn tokens.
    let details = ProjectBillingDetails {
        name: Some("Acme <!channel> & <https://evil.test>".to_string()),
        created_owner_name: Some("Ada <@U123>".to_string()),
        created_owner_email: Some("ada@acme.test".to_string()),
        ..ProjectBillingDetails::default()
    };
    let slack_text =
        OperatorSlackNotice::ai_balance_refilled_text(project_id, &details, 25.0, 30.0, true);
    assert!(slack_text.contains("Acme &lt;!channel&gt; &amp; &lt;https://evil.test&gt;"));
    assert!(slack_text.contains("Ada &lt;@U123&gt; (ada@acme.test)"));
    assert!(slack_text.contains("*AI Balance Refilled:*"));
    assert!(slack_text.contains("*Refill Amount:* $25\u{00A0}USD"));
    assert!(slack_text.contains("*Current Balance:* $30\u{00A0}USD"));
    assert!(slack_text.contains("*Recharge Type:* Auto Recharge"));

    // Daily limit reset timestamp format matches Node (`HH:mm UTC on MMM D, YYYY`).
    let reset = Utc.with_ymd_and_hms(2026, 4, 21, 0, 0, 0).single();
    assert_eq!(
        reset.map(format_reset_timestamp_utc).as_deref(),
        Some("00:00 UTC on Apr 21, 2026")
    );

    // Failed auto-recharge bodies match Node.
    let no_pm = AiAutoRechargeFailedOwnerNotice::no_payment_methods_body(Some("Acme"));
    assert!(no_pm.contains("We could not find a payment method for the project."));
    let declined = AiAutoRechargeFailedOwnerNotice::charge_failed_body(Some("Acme"));
    assert!(declined.contains("payment method is up to date"));
    let mkt = AiAutoRechargeFailedOwnerNotice::marketplace_failure_body(
        Some("Acme"),
        Some("Entitlement expired."),
    );
    assert!(mkt.contains("Entitlement expired."));
    assert_eq!(
        billing_failure_notice_throttle_key(project_id),
        format!("billing-failure-notice-{project_id}-ai-credit-recharge-failed")
    );

    // Credits used-up HTML switches action copy between auto-recharge off and on.
    let html_off = AiCreditsUsedUpOwnerNotice::html(Some(DASHBOARD_URL), project_id, false);
    assert!(html_off.contains(&escape_html(PROJECT_AI_CREDITS_USED_UP_OWNER_SENTENCE)));
    assert!(html_off.contains(PROJECT_AI_BALANCE_OWNER_SENTENCE));
    assert!(html_off.contains(PROJECT_AI_CREDITS_USED_UP_OWNER_FREQUENCY_SENTENCE));
    assert!(html_off.contains(&format!("{DASHBOARD_URL}/{project_id}/settings/ai-credits")));

    let html_on = AiCreditsUsedUpOwnerNotice::html(Some(DASHBOARD_URL), project_id, true);
    assert!(html_on.contains(&escape_html(
        PROJECT_AI_AUTO_RECHARGE_COULD_NOT_ADD_OWNER_SENTENCE
    )));

    Ok(())
}

#[tokio::test]
async fn http_operator_slack_sender_posts_to_webhook_and_enforces_ssrf_by_default() -> TestResult {
    let captured: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route(
            "/services/test",
            post(
                |State(log): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
                    log.lock().push(body);
                    StatusCode::OK
                },
            ),
        )
        .with_state(Arc::clone(&captured));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let webhook_url = format!("http://127.0.0.1:{}/services/test", addr.port());

    // Default SSRF policy refuses loopback + plain http.
    let strict_sender = HttpOperatorSlackSender::new(None);
    let refused = strict_sender
        .post_operator_slack(OperatorSlackMessage {
            webhook_url: webhook_url.clone(),
            text: "should be blocked".to_string(),
            about: "AI balance refill".to_string(),
            project_id: None,
        })
        .await;
    assert!(refused.is_err(), "default SSRF policy must block loopback");
    assert!(captured.lock().is_empty());

    // Loopback-allowed policy (test seam) delivers the exact JSON payload.
    let loopback_sender = HttpOperatorSlackSender::new(None).with_ssrf_policy(SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
        ..SsrfPolicy::default()
    });
    loopback_sender
        .post_operator_slack(OperatorSlackMessage {
            webhook_url,
            text: "AI credits refilled: $25.00 USD".to_string(),
            about: "AI balance refill".to_string(),
            project_id: Some(Uuid::new_v4()),
        })
        .await
        .map_err(|e| format!("expected loopback slack post to succeed: {e}"))?;

    let bodies = captured.lock().clone();
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["text"], "AI credits refilled: $25.00 USD");

    server.abort();
    Ok(())
}

#[tokio::test]
async fn pg_project_owner_recipients_excludes_unaccepted_and_blocked_owners() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = pg_store_on(&pool);
    let project_id = Uuid::new_v4();
    let accepted_owner = Uuid::new_v4();
    let pending_owner = Uuid::new_v4();
    let blocked_owner = Uuid::new_v4();
    let regular_member = Uuid::new_v4();

    insert_user(&pool, accepted_owner, "owner@acme.test", "Ada Owner").await?;
    insert_user(&pool, pending_owner, "pending@acme.test", "Pending Owner").await?;
    insert_user(&pool, blocked_owner, "blocked@acme.test", "Blocked Owner").await?;
    insert_user(&pool, regular_member, "member@acme.test", "Regular Member").await?;

    insert_project_with_owner(
        &pool,
        project_id,
        "Acme",
        &ProjectAiRow::default(),
        &ProjectBillingDetails::default(),
        accepted_owner,
    )
    .await?;

    add_team_permission_member(
        &pool,
        project_id,
        pending_owner,
        "ProjectOwner",
        false,
        false,
    )
    .await?;
    add_team_permission_member(
        &pool,
        project_id,
        blocked_owner,
        "ProjectOwner",
        true,
        false,
    )
    .await?;
    add_team_permission_member(&pool, project_id, blocked_owner, "ProjectOwner", true, true)
        .await?;
    add_team_permission_member(
        &pool,
        project_id,
        regular_member,
        "ProjectMember",
        true,
        false,
    )
    .await?;

    let owners = store.project_owner_recipients(project_id).await?;
    assert_eq!(owners.len(), 1);
    assert_eq!(owners[0].user_id, accepted_owner);
    assert_eq!(owners[0].email, "owner@acme.test");
    assert_eq!(owners[0].name.as_deref(), Some("Ada Owner"));

    Ok(())
}

#[tokio::test]
async fn pg_manual_vs_auto_recharge_and_failure_notices_once_a_day() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = pg_store_on(&pool);
    let owner_id = Uuid::new_v4();
    insert_user(&pool, owner_id, "owner@acme.test", "Ada").await?;

    let project_id = Uuid::new_v4();
    insert_project_with_owner(
        &pool,
        project_id,
        "Acme Corp",
        &ProjectAiRow {
            enable_ai: true,
            ai_current_balance_in_usd_cents: 500,
            enable_auto_recharge_ai_balance: true,
            auto_ai_recharge_by_balance_in_usd: 25,
            auto_recharge_ai_when_current_balance_falls_in_usd: 10,
            ..ProjectAiRow::default()
        },
        &ProjectBillingDetails {
            name: Some("Acme Corp".to_string()),
            payment_provider_customer_id: Some("cus_acme".to_string()),
            created_owner_name: Some("Ada".to_string()),
            created_owner_email: Some("owner@acme.test".to_string()),
            ..ProjectBillingDetails::default()
        },
        owner_id,
    )
    .await?;

    let notifier = Arc::new(RecordingAiNotificationSender::new());
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let guard = RechargeGuard::new(cache.clone(), cache.clone());
    let charger = Arc::new(ScriptedCharger::new(ChargerBehavior::Succeed));

    let billing = AiBilling::new(store.clone(), guard, true, Some(charger.clone()))
        .with_notifier(notifier.clone())
        .with_operator_slack_webhook(Some("https://hooks.slack.test/services/refill".to_string()));
    let workers = Workers::on(&pool);

    // 1. Manual recharge sends owner confirmation email AND operator Slack notice.
    let new_balance = billing.recharge_balance(project_id, 25.0).await?;
    assert_eq!(new_balance, 3_000);
    tokio::time::sleep(Duration::from_millis(50)).await;

    let emails = notifier.emails();
    assert_eq!(emails.len(), 1);
    assert_eq!(
        emails[0].subject,
        "AI Balance Recharge Successful for project - Acme Corp"
    );
    assert!(emails[0].message.as_str().contains("25\u{00A0}USD"));
    assert!(emails[0].message.as_str().contains("30\u{00A0}USD"));
    assert_eq!(emails[0].recipients.len(), 1);
    assert_eq!(emails[0].recipients[0].email, "owner@acme.test");

    let slacks = notifier.slack_messages();
    assert_eq!(slacks.len(), 1);
    assert!(slacks[0].text.contains("*AI Balance Refilled:*"));
    assert!(slacks[0].text.contains("*Recharge Type:* Manual"));
    assert!(slacks[0].text.contains("Acme Corp"));

    // 2. Auto-recharge suppresses owner confirmation email but STILL posts operator Slack notice.
    notifier.clear();
    store.deduct_ai_balance(project_id, 2_500).await?; // balance back to 500 (< $10 threshold)
    let after_auto = billing.recharge_if_balance_is_low(project_id, None).await?;
    assert_eq!(after_auto, 3_000);
    tokio::time::sleep(Duration::from_millis(50)).await;

    assert!(
        notifier.emails().is_empty(),
        "Auto Recharge must not send owner confirmation email"
    );
    let auto_slacks = notifier.slack_messages();
    assert_eq!(auto_slacks.len(), 1);
    assert!(auto_slacks[0]
        .text
        .contains("*Recharge Type:* Auto Recharge"));

    // 3. A card that is refused: the owners are owed an email. The mail server is away, so the
    //    next run tells them, and only then is the project marked as told.
    notifier.clear();
    store.deduct_ai_balance(project_id, 2_500).await?; // balance back to 500
    charger.set_behavior(ChargerBehavior::RefuseCard(
        "Insufficient funds".to_string(),
    ));
    let first_err = billing.recharge_if_balance_is_low(project_id, None).await;
    assert!(first_err.is_err());
    workers.mail.refuse(1);
    assert_eq!(workers.tell_owners().await?, 1);
    assert!(workers.told().is_empty());
    assert!(!is_told_of_a_failed_recharge(&pool, project_id).await?);
    assert_eq!(workers.tell_owners().await?, 0);
    assert_eq!(
        workers.told(),
        ["ACTION REQUIRED: AI Balance Recharge Failed for project - Acme Corp"]
    );
    assert!(workers
        .last_email()
        .contains("payment method is up to date"));
    assert!(is_told_of_a_failed_recharge(&pool, project_id).await?);

    // An hour later the card is refused again: the owners hear of it once a day.
    let recent_failure = format!("ai-auto-recharge-failed-{project_id}");
    cache.delete(&recent_failure).await?;
    let second_err = billing.recharge_if_balance_is_low(project_id, None).await;
    assert!(second_err.is_err());
    let owed = owed_notices(&pool, AiRechargeFailedNotice::JOB).await?;
    assert_eq!(owed.len(), 1);
    assert_eq!(workers.tell_owners().await?, 0);
    assert_eq!(workers.told().len(), 1);

    // 4. Manual recharge failure does NOT email owners.
    let manual_err = billing.recharge_balance(project_id, 25.0).await;
    assert!(manual_err.is_err());
    let owed = owed_notices(&pool, AiRechargeFailedNotice::JOB).await?;
    assert!(
        owed.is_empty(),
        "Manual recharge failure must not send auto-recharge failure owner notice"
    );
    assert!(notifier.emails().is_empty());

    // 5. Subsequent successful recharge resets failed/low/notEnabled flags in PG.
    sqlx::query(
        r#"UPDATE "Project" SET "notEnabledAiNotificationSentToOwners" = TRUE WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    charger.set_behavior(ChargerBehavior::Succeed);
    billing.recharge_balance(project_id, 25.0).await?;

    let reset_row = sqlx::query(
        r#"SELECT "lowAiBalanceNotificationSentToOwners", "failedAiBalanceChargeNotificationSentToOwners", "notEnabledAiNotificationSentToOwners" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert!(!reset_row.try_get::<bool, _>("lowAiBalanceNotificationSentToOwners")?);
    assert!(!reset_row.try_get::<bool, _>("failedAiBalanceChargeNotificationSentToOwners")?);
    assert!(!reset_row.try_get::<bool, _>("notEnabledAiNotificationSentToOwners")?);

    // 6. The next day there is no payment method: the owners hear of that.
    let told_that_day = billing_failure_notice_throttle_key(project_id);
    workers.claims.delete(&told_that_day).await?;
    store.deduct_ai_balance(project_id, 2_500).await?;
    charger.set_behavior(ChargerBehavior::NoPaymentMethods);
    assert!(billing
        .recharge_if_balance_is_low(project_id, None)
        .await
        .is_err());
    assert_eq!(workers.tell_owners().await?, 0);
    assert_eq!(workers.told().len(), 2);
    assert!(workers
        .last_email()
        .contains("We could not find a payment method for the project."));

    // 7. Marketplace auto-recharge failure emails owners with marketplace details.
    let mkt_project = Uuid::new_v4();
    insert_project_with_owner(
        &pool,
        mkt_project,
        "Marketplace Co",
        &ProjectAiRow {
            enable_ai: true,
            ai_current_balance_in_usd_cents: 100,
            enable_auto_recharge_ai_balance: true,
            auto_ai_recharge_by_balance_in_usd: 25,
            auto_recharge_ai_when_current_balance_falls_in_usd: 10,
            ..ProjectAiRow::default()
        },
        &ProjectBillingDetails {
            name: Some("Marketplace Co".to_string()),
            billing_marketplace: Some("AWS".to_string()),
            ..ProjectBillingDetails::default()
        },
        owner_id,
    )
    .await?;
    charger.set_behavior(ChargerBehavior::RefuseMarketplace(
        "Entitlement expired".to_string(),
    ));
    assert!(billing
        .recharge_if_balance_is_low(mkt_project, None)
        .await
        .is_err());
    assert_eq!(workers.tell_owners().await?, 0);
    assert_eq!(workers.told().len(), 3);
    assert!(workers.last_email().contains("Entitlement expired"));

    // 8. Credits that are added before the owners could be told leave nothing to put right.
    let told_that_day = billing_failure_notice_throttle_key(mkt_project);
    workers.claims.delete(&told_that_day).await?;
    let recent_failure = format!("ai-auto-recharge-failed-{mkt_project}");
    cache.delete(&recent_failure).await?;
    assert!(billing
        .recharge_if_balance_is_low(mkt_project, None)
        .await
        .is_err());
    store.credit_ai_balance(mkt_project, 5_000).await?;
    assert_eq!(workers.tell_owners().await?, 0);
    assert_eq!(workers.told().len(), 3);
    assert!(charger.call_count() >= 4);

    Ok(())
}

#[tokio::test]
async fn pg_ai_service_credits_used_up_and_daily_limits_notify_owners_once_atomically() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = pg_store_on(&pool);
    let owner_id = Uuid::new_v4();
    insert_user(&pool, owner_id, "owner@acme.test", "Ada").await?;

    let provider_id = Uuid::new_v4();
    insert_global_billable_provider(&pool, provider_id, 500).await?;

    let workers = Workers::on(&pool);

    // --- Part A: Credits used up racing refusals send ONLY 1 owner email ---
    let credits_project = Uuid::new_v4();
    insert_project_with_owner(
        &pool,
        credits_project,
        "Zero Credit Co",
        &ProjectAiRow {
            enable_ai: true,
            ai_current_balance_in_usd_cents: 0,
            enable_auto_recharge_ai_balance: false,
            ..ProjectAiRow::default()
        },
        &ProjectBillingDetails {
            name: Some("Zero Credit Co".to_string()),
            ..ProjectBillingDetails::default()
        },
        owner_id,
    )
    .await?;

    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let guard = RechargeGuard::new(cache.clone(), cache.clone());
    let billing = AiBilling::new(store.clone(), guard, true, None);
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        true,
    );
    let llm = Arc::new(StaticLlmBackend {
        usage: LLMUsage {
            prompt_tokens: 400_000,
            completion_tokens: 100_000,
            total_tokens: 500_000,
            cached_input_tokens: None,
            cache_creation_tokens: None,
        },
    });
    let service = AiService::new(
        store.clone(),
        store.clone(),
        store.clone(),
        usage,
        billing,
        llm,
    );

    let req1 = AiLogRequest::new(credits_project, "Ask AI", vec![]);
    let req2 = AiLogRequest::new(credits_project, "Ask AI", vec![]);
    let (r1, r2) = tokio::join!(
        service.execute_with_logging(req1),
        service.execute_with_logging(req2),
    );
    assert!(r1.is_err());
    assert!(r2.is_err());

    // The mail server is away: the next run tells them, once.
    workers.mail.refuse(1);
    assert_eq!(workers.tell_owners().await?, 1);
    assert_eq!(workers.tell_owners().await?, 0);
    let used_up = "AI credits used up for Zero Credit Co";
    assert_eq!(
        workers.told(),
        [used_up],
        "concurrent insufficient-balance refusals must send only 1 owner email"
    );
    let email = workers.last_email();
    assert!(email.contains(&escape_html(PROJECT_AI_CREDITS_USED_UP_OWNER_SENTENCE)));
    assert!(email.contains(PROJECT_AI_BALANCE_OWNER_SENTENCE));
    assert!(email.contains(&format!(
        "{DASHBOARD_URL}/{credits_project}/settings/ai-credits"
    )));

    // Part A2: Refill to 250 cents (= exact cost of 1 call: 500k tokens @ 500c/1M = 250c) ->
    // `after_billed_call` finds the credits used up again, and the owners are told again.
    store.credit_ai_balance(credits_project, 250).await?;
    let billed_ok = service
        .execute_with_logging(AiLogRequest::new(credits_project, "Ask AI", vec![]))
        .await;
    assert!(billed_ok.is_ok(), "call with 250 cents must succeed");
    // `after_billed_call` runs behind the call.
    for _ in 0..200 {
        if !owed_notices(&pool, AiCreditsUsedUpNotice::JOB)
            .await?
            .is_empty()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(workers.tell_owners().await?, 0);
    assert_eq!(
        workers.told(),
        [used_up; 2],
        "after_billed_call must email owners once when billed call exhausts credits"
    );

    // Part A3: used up once more, and filled before they could be told: they are not told late.
    store.credit_ai_balance(credits_project, 0).await?;
    assert!(
        store
            .claim_ai_credits_used_up_notice(credits_project)
            .await?
    );
    store.credit_ai_balance(credits_project, 5_000).await?;
    assert_eq!(workers.tell_owners().await?, 0);
    assert_eq!(workers.told().len(), 2);

    // --- Part B: Daily token limit & daily spend limit atomic PG claims ---
    let limits_project = Uuid::new_v4();
    insert_project_with_owner(
        &pool,
        limits_project,
        "Limited Co",
        &ProjectAiRow {
            enable_ai: true,
            ai_current_balance_in_usd_cents: 10_000,
            ai_daily_token_limit: Some(1_000),
            ai_daily_spend_limit_in_usd: Some(5),
            ..ProjectAiRow::default()
        },
        &ProjectBillingDetails {
            name: Some("Limited Co".to_string()),
            ..ProjectBillingDetails::default()
        },
        owner_id,
    )
    .await?;

    // Seed an LlmLog row that already exceeds the 1,000-token daily limit today.
    let mut seed_log = LlmLogRecord::new(limits_project, LlmLogStatus::Success);
    seed_log.total_tokens = 1_200;
    seed_log.cost_in_usd_cents = 600; // $6 > $5 daily spend limit too
    seed_log.was_billed = true;
    seed_log.is_global_provider = true;
    seed_log.llm_provider_id = Some(provider_id);
    seed_log.model_name = Some("gpt-4o".to_string());
    seed_log.feature = Some("Ask AI".to_string());
    store.create_log(seed_log).await?;

    let (t1, t2) = tokio::join!(
        service.execute_with_logging(AiLogRequest::new(limits_project, "Ask AI", vec![])),
        service.execute_with_logging(AiLogRequest::new(limits_project, "Ask AI", vec![])),
    );
    assert!(t1.is_err());
    assert!(t2.is_err());

    workers.mail.refuse(1);
    assert_eq!(workers.tell_owners().await?, 1);
    assert_eq!(workers.tell_owners().await?, 0);
    assert_eq!(
        workers.told()[2..],
        [ProjectAiDailyLimitOwnerNotice::subject(
            ProjectAiDailyLimit::Tokens,
            Some("Limited Co")
        )],
        "concurrent daily token-limit refusals must email owners once"
    );
    let email = workers.last_email();
    assert!(email.contains("1,200 of 1,000 tokens used today"));
    assert!(email.contains(PROJECT_AI_DAILY_LIMIT_OWNER_FREQUENCY_SENTENCE));
    assert!(email.contains(&format!(
        "{DASHBOARD_URL}/{limits_project}/settings/ai-features"
    )));

    // Raise token limit so spend limit is hit on the same UTC day -> sends distinct spend email once.
    sqlx::query(r#"UPDATE "Project" SET "aiDailyTokenLimit" = 100000 WHERE "_id" = $1"#)
        .bind(limits_project)
        .execute(&pool)
        .await?;

    let (s1, s2) = tokio::join!(
        service.execute_with_logging(AiLogRequest::new(limits_project, "Ask AI", vec![])),
        service.execute_with_logging(AiLogRequest::new(limits_project, "Ask AI", vec![])),
    );
    assert!(s1.is_err());
    assert!(s2.is_err());

    assert_eq!(workers.tell_owners().await?, 0);
    assert_eq!(
        workers.told()[3..],
        [ProjectAiDailyLimitOwnerNotice::subject(
            ProjectAiDailyLimit::Spend,
            Some("Limited Co")
        )],
        "concurrent daily spend-limit refusals must email owners once"
    );
    assert!(workers.last_email().contains("$6 of $5 spent today"));

    // Verify PostgreSQL persisted both timestamps and atomic re-claim returns false on same day.
    let now = Utc::now();
    let resets_at = now + chrono::Duration::hours(1);
    let reached = |limit| AiDailyLimitNotice {
        project_id: limits_project,
        limit,
        used_tokens: 1_200,
        spent_in_usd_cents: 600,
        resets_at,
    };
    let (tokens, spend) = (
        reached(ProjectAiDailyLimit::Tokens),
        reached(ProjectAiDailyLimit::Spend),
    );
    assert!(!store.mark_ai_daily_limit_reached(&tokens, now).await?);
    assert!(!store.mark_ai_daily_limit_reached(&spend, now).await?);
    assert!(owed_notices(&pool, AiDailyLimitNotice::JOB)
        .await?
        .is_empty());

    // Next UTC day allows claiming again. The token limit was raised above what was used, so AI
    // goes on, and that day is over before the owners could be told of the other.
    let tomorrow = now + chrono::Duration::days(1);
    let over = AiDailyLimitNotice {
        resets_at: now - chrono::Duration::minutes(1),
        ..spend
    };
    assert!(store.mark_ai_daily_limit_reached(&tokens, tomorrow).await?);
    assert!(store.mark_ai_daily_limit_reached(&over, tomorrow).await?);
    assert_eq!(owed_notices(&pool, AiDailyLimitNotice::JOB).await?.len(), 2);
    assert_eq!(workers.tell_owners().await?, 0);
    assert_eq!(workers.told().len(), 4);

    Ok(())
}

#[tokio::test]
async fn pg_pipelines_record_usage_persists_llm_logs_and_deducts_balance_atomically() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = pg_store_on(&pool);
    let owner_id = Uuid::new_v4();
    insert_user(&pool, owner_id, "owner@acme.test", "Ada").await?;

    let provider_id = Uuid::new_v4();
    // 200 cents ($2) per million tokens -> 500,000 tokens = 100 cents ($1.00) per call.
    insert_global_billable_provider(&pool, provider_id, 200).await?;

    let project_id = Uuid::new_v4();
    insert_project_with_owner(
        &pool,
        project_id,
        "Pipeline Co",
        &ProjectAiRow {
            enable_ai: true,
            ai_current_balance_in_usd_cents: 200, // enough for 2 calls of 100 cents each
            enable_auto_recharge_ai_balance: false,
            ..ProjectAiRow::default()
        },
        &ProjectBillingDetails {
            name: Some("Pipeline Co".to_string()),
            ..ProjectBillingDetails::default()
        },
        owner_id,
    )
    .await?;

    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let guard = RechargeGuard::new(cache.clone(), cache.clone());
    let live_billing = AiBilling::new(store.clone(), guard, true, None);
    let state = AiState::new(LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: None,
        base_url: None,
        model_name: Some("gpt-4o".to_string()),
        is_global_provider: true,
        azure_api_version: None,
        request_timeout_in_seconds: None,
    })
    .with_live_billing(live_billing, store.clone());

    let usage = LLMUsage {
        prompt_tokens: 400_000,
        completion_tokens: 100_000,
        total_tokens: 500_000,
        cached_input_tokens: None,
        cache_creation_tokens: None,
    };

    // Two concurrent pipeline calls each spend 100 cents -> balance drops from 200 -> 0 atomically.
    let project_id_str = project_id.to_string();
    tokio::join!(
        state.record_usage_and_log(&project_id_str, "Ask AI Chat", "gpt-4o", &usage, None, None,),
        state.record_usage_and_log(&project_id_str, "Ask AI Chat", "gpt-4o", &usage, None, None,),
    );

    let row = store
        .project_ai_row(project_id)
        .await?
        .ok_or("project row missing")?;
    assert_eq!(
        row.ai_current_balance_in_usd_cents, 0,
        "concurrent pipeline deductions must both subtract atomically"
    );
    assert!(
        row.low_ai_balance_notification_sent_to_owners,
        "draining balance to 0 must claim lowAiBalanceNotificationSentToOwners"
    );

    let log_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "LlmLog" WHERE "projectId" = $1 AND "wasBilled" = true AND "costInUSDCents" = 100"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        log_count, 2,
        "both pipeline LlmLog rows must persist in PostgreSQL"
    );

    let workers = Workers::on(&pool);
    assert_eq!(workers.tell_owners().await?, 0);
    assert_eq!(
        workers.told(),
        ["AI credits used up for Pipeline Co"],
        "exhausting credits via concurrent pipeline calls must email owners once"
    );

    assert!(!store.global_providers().await?.is_empty());

    Ok(())
}

#[derive(Debug, Default)]
struct RecordingClosedLoopPublisher {
    events: Mutex<Vec<ClosedLoopEventNotification>>,
}

#[async_trait]
impl ClosedLoopEventPublisher for RecordingClosedLoopPublisher {
    async fn publish(&self, event: ClosedLoopEventNotification) {
        self.events.lock().push(event);
    }
}

#[tokio::test]
async fn no_closed_loop_event_is_made_up_for_triage_a_revert_or_a_workers_status() -> TestResult {
    let publisher = Arc::new(RecordingClosedLoopPublisher::default());
    let llm = Arc::new(StaticLlmBackend {
        usage: LLMUsage {
            prompt_tokens: 100,
            completion_tokens: 50,
            total_tokens: 150,
            cached_input_tokens: None,
            cache_creation_tokens: None,
        },
    });
    let cache = Arc::new(LocalCacheBackend::new(100));
    let billing = Arc::new(ou_ai::governance::AIBillingService::new(
        cache,
        Arc::new(ou_ai::governance::AlwaysSucceedCharger),
    ));
    let state = Arc::new(
        AiState::with_backends(
            LLMProviderConfig {
                llm_type: LlmType::OpenAI,
                api_key: None,
                base_url: None,
                model_name: Some("gpt-4o".to_string()),
                is_global_provider: false,
                azure_api_version: None,
                request_timeout_in_seconds: None,
            },
            billing,
            llm,
        )
        .with_closed_loop_publisher(publisher.clone()),
    );
    let project_id = Uuid::new_v4().to_string();
    state.register_project(&project_id, 1_000);

    let task = state
        .pipeline_store
        .create_code_fix_task(CodeFixTaskRecord {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            task_type: "FixException".to_string(),
            status: "InProgress".to_string(),
            source_id: Some("exc-1".to_string()),
            pull_request_url: None,
        })
        .await?;
    let app = build_test_pipelines_router_without_auth(Arc::clone(&state));

    // 1. Polling the insight triage panel reads the insight's run: it starts no model call and
    //    sends no event (an insight that is not there is not found).
    let triage_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/ai-insight/triage-run")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "projectId": project_id,
                        "insightId": "ins-1",
                        "serviceId": "svc-1",
                        "serviceName": "checkout"
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(triage_resp.status(), StatusCode::BAD_REQUEST);

    // 2. A deploy regression revert is refused on this server (no revert pull request can be
    //    opened), so it emits nothing: `deploy.regressed` is not claimed.
    let deploy_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/ai-insight/deploy-regression-revert")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "projectId": project_id,
                        "insightId": "ins-2",
                        "serviceId": "svc-1",
                        "serviceName": "checkout",
                        "version": "v4.2.0"
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(deploy_resp.status(), StatusCode::BAD_REQUEST);

    // 3. A worker says how its run went, and nothing more: a verdict in production or a
    //    failing check is OneUptime's own to find, so no status makes such an event.
    for status in ["Verified", "Regressed", "CiFailed"] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/ai-agent-task/update-task-status")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "projectId": project_id,
                            "taskId": task.id,
                            "status": status,
                            "pullRequestNumber": 77
                        })
                        .to_string(),
                    ))?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }
    assert!(publisher.events.lock().is_empty());

    Ok(())
}

#[tokio::test]
async fn add_ai_credits_ignores_soft_deleted_project() -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "aiCurrentBalanceInUSDCents", "deletedAt")
           VALUES ($1, 1, 'SoftDeleted AI', $2, 300, NOW())"#,
    )
    .bind(project_id)
    .bind(format!("soft-del-ai-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let mut conn = pool.acquire().await?;
    let credited = add_ai_credits(&mut conn, project_id, 2_000).await?;
    assert_eq!(credited, None);

    let balance: i32 = sqlx::query_scalar(
        r#"SELECT "aiCurrentBalanceInUSDCents" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(balance, 300);

    Ok(())
}
